//! The titlebar status action resumes the original rename.
use crate::nsh::window::feature_states;
use std::{cell::RefCell, rc::Rc};

use nsh_core::{AccessibilityRole, element::Root};
use octarium_domain::settings::locale::SupportedLocale;
use octarium_i18n::I18n;

use octarium_ui_window::menu::tests::MenuHarness;

use super::*;
use crate::{
    nsh::window::rename::Phase,
    runtime::{
        Connection,
        tests::rename::{Harness, model, peer},
    },
};

type Action = Box<dyn FnOnce(ViewState)>;
thread_local! {
    static CONNECTION: RefCell<Option<Connection>> = const { RefCell::new(None) };
    static ACTION: RefCell<Option<Action>> = const { RefCell::new(None) };
}

#[component]
fn Fixture() -> impl IntoElement {
    let state = ViewState::fixture(CONNECTION.with(|s| s.borrow_mut().take().unwrap()));
    let (mut facts, capture) = model();
    // Selection admission is the production coordinator, not a fabricated
    // model.selected field. The detached worker performs no acquisition.
    state.select_workspace(capture.workspace.clone());
    let request = state.model.with_untracked(|m| m.request);
    facts.request = request;
    facts.registry_request = Some(request);
    facts.selected = Some(capture.workspace);
    state.model.set(facts.into());
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
        SignalEquals::Never,
    );
    let drive = state.clone();
    view()
        .flex_col()
        .w_full()
        .h_full()
        .child(naming_status(state.clone(), copy.read_only()))
        .child(
            nsh_base::button()
                .accessibility_label("Drive header")
                .on_press(move || ACTION.with(|s| s.borrow_mut().take().unwrap())(drive.clone())),
        )
        .child(crate::nsh::ui::shell::naming::naming(
            state,
            copy.read_only(),
        ))
}

#[component]
fn AlignmentFixture() -> impl IntoElement {
    let state = ViewState::fixture(CONNECTION.with(|s| s.borrow_mut().take().unwrap()));
    let (mut facts, capture) = model();
    state.select_workspace(capture.workspace.clone());
    let request = state.model.with_untracked(|m| m.request);
    facts.request = request;
    facts.registry_request = Some(request);
    facts.selected = Some(capture.workspace);
    state.model.set(facts.into());
    let layout = Layout::new(
        &state,
        &crate::nsh::window::pane::projection::Pane::new(&state),
    );
    let settings =
        octarium_ui_settings::view::panel::SettingsPanel::new(Err("isolated header".into()));
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
        SignalEquals::Never,
    );
    view()
        .flex_col()
        .w_full()
        .h_full()
        .child(titlebar(state, layout, settings, copy.read_only()))
}

#[test]
fn wordmark_breadcrumb_and_actions_share_the_header_axis() {
    for (width, height, compact) in [
        (1180.0, dimension::WINDOW_HEADER, false),
        (420.0, dimension::WINDOW_HEADER_COMPACT, true),
    ] {
        let peer = peer(|_| None);
        let mut harness = Harness::new(peer.control.clone());
        CONNECTION.with(|s| *s.borrow_mut() = Some(harness.detach()));
        let ui = MenuHarness::without_motion(&Root::new::<AlignmentFixture>(|| ()), width, 700.0);
        let bar = ui.test_ids["shell-titlebar"];
        let center = |mut id| {
            let mut y = ui.frames[&id].size.height.0 / 2.0;
            while id != bar {
                y += ui.frames[&id].origin.y.0;
                id = ui.parents[&id];
            }
            y
        };
        assert_eq!(ui.frames[&bar].size.height.0, height);
        let align = |id| {
            let offset = center(id) - height / 2.0;
            assert!(
                offset.abs() <= 0.6,
                "node {id:?} at {width} pt: {offset} pt off axis"
            );
        };
        align(ui.labels["Theme"]);
        align(
            ui.labels[if compact {
                "Show tools panel"
            } else {
                "Hide tools panel"
            }],
        );
        align(
            ui.labels[if compact {
                "Show sidebar"
            } else {
                "Hide sidebar"
            }],
        );
        let title = ui.test_ids["shell-titlebar-primary-title"];
        assert_eq!(ui.texts[&title], "Old name");
        align(title);
        if !compact {
            for label in ["octarium", "Project", "/"] {
                let (&id, _) = ui
                    .texts
                    .iter()
                    .find(|(_, text)| text.as_str() == label)
                    .unwrap();
                align(id);
            }
        }
    }
}

#[component]
fn CompactDetailFixture() -> impl IntoElement {
    use crate::nsh::ui::shell::layout::AuxiliaryPage;
    let state = ViewState::fixture(CONNECTION.with(|s| s.borrow_mut().take().unwrap()));
    let (mut facts, capture) = model();
    state.select_workspace(capture.workspace.clone());
    let request = state.model.with_untracked(|m| m.request);
    facts.request = request;
    facts.registry_request = Some(request);
    facts.selected = Some(capture.workspace);
    state.model.set(facts.into());
    let layout = Layout::new(
        &state,
        &crate::nsh::window::pane::projection::Pane::new(&state),
    );
    let settings =
        octarium_ui_settings::view::panel::SettingsPanel::new(Err("isolated header".into()));
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
        SignalEquals::Never,
    );
    let open_state = state.clone();
    let open_layout = layout.clone();
    let file_state = state.clone();
    let detail = layout.compact_detail();
    let editor = layout.compact_editor();
    view()
        .flex_col()
        .w_full()
        .h_full()
        .optional_label(move || {
            Some(format!("detail:{} editor:{}", detail.get(), editor.get()).into())
        })
        .child(
            nsh_base::button()
                .accessibility_label("Open details")
                .on_press(move || open_layout.show_auxiliary(&open_state, AuxiliaryPage::Files)),
        )
        .child(
            nsh_base::button()
                .accessibility_label("Open file")
                .on_press(move || {
                    let file =
                        octarium_domain::workspace::WorkspaceFileId::new("src/main.rs").unwrap();
                    let active = file_state.active();
                    let workspace = active
                        .selected_workspace
                        .get_untracked()
                        .or_else(|| active.model.with_untracked(|m| m.selected.clone()))
                        .expect("fixture selects a workspace");
                    let pane = crate::nsh::window::pane::projection::Pane::new(&active);
                    pane.open_file(octarium_ui_files::plugin::kernel::item(workspace, file));
                    feature_states()
                        .files()
                        .window()
                        .opened
                        .update(|seq| *seq += 1);
                }),
        )
        .child(titlebar(state, layout, settings, copy.read_only()))
}

#[test]
fn compact_detail_swaps_the_drawer_toggle_for_back() {
    let peer = peer(|_| None);
    let mut harness = Harness::new(peer.control.clone());
    CONNECTION.with(|s| *s.borrow_mut() = Some(harness.detach()));
    let mut ui =
        MenuHarness::without_motion(&Root::new::<CompactDetailFixture>(|| ()), 420.0, 700.0);
    assert!(ui.labels.contains_key("detail:false editor:false"));
    assert!(ui.labels.contains_key("Show sidebar"));
    ui.press("Open details");
    assert!(ui.labels.contains_key("detail:true editor:false"));
    assert!(ui.labels.contains_key("Back to conversation"));
    ui.press("Back to conversation");
    assert!(ui.labels.contains_key("detail:false editor:false"));
    assert!(ui.labels.contains_key("Show sidebar"));
    assert!(ui.labels.contains_key("Show tools panel"));
}

#[test]
fn compact_editor_shows_file_name_and_returns_to_files() {
    let peer = peer(|_| None);
    let mut harness = Harness::new(peer.control.clone());
    CONNECTION.with(|s| *s.borrow_mut() = Some(harness.detach()));
    let mut ui =
        MenuHarness::without_motion(&Root::new::<CompactDetailFixture>(|| ()), 420.0, 700.0);
    ui.press("Open details");
    assert!(ui.labels.contains_key("detail:true editor:false"));
    ui.press("Open file");
    assert!(ui.labels.contains_key("detail:false editor:true"));
    assert!(ui.labels.contains_key("Back to files"));
    assert!(ui.texts.values().any(|t| t == "main.rs"));
    assert!(ui.texts.values().any(|t| t == "src"));
    ui.press("Back to files");
    assert!(ui.labels.contains_key("detail:true editor:false"));
    assert!(ui.labels.contains_key("Back to conversation"));
    ui.press("Back to conversation");
    assert!(
        ui.labels.contains_key("detail:false editor:false"),
        "labels={:?}",
        ui.labels.keys().collect::<Vec<_>>()
    );
    assert!(ui.labels.contains_key("Show sidebar"));
}

fn ui(h: &mut Harness) -> MenuHarness {
    CONNECTION.with(|s| *s.borrow_mut() = Some(h.detach()));
    MenuHarness::new(&Root::new::<Fixture>(|| ()), 700.0, 600.0)
}
fn run(ui: &mut MenuHarness, f: impl FnOnce(ViewState) + 'static) {
    ACTION.with(|s| *s.borrow_mut() = Some(Box::new(f)));
    ui.press("Drive header");
}

#[test]
fn status_action_reopens_the_same_hidden_original_even_after_selection_disappears() {
    let peer = peer(|_| None);
    let mut h = Harness::new(peer.control.clone());
    let mut ui = ui(&mut h);
    assert!(!ui.labels.contains_key("Rename…"));
    let identity = Rc::new(RefCell::new(None));
    let saved = identity.clone();
    run(&mut ui, move |state| {
        let (request, service, key) = state.model.with_untracked(|m| {
            (
                m.request,
                m.registry_service.clone(),
                m.selected.clone().unwrap(),
            )
        });
        state.rename_workspace(request, service, key.clone(), element_ref());
        let naming = state.naming.get_untracked().unwrap();
        *saved.borrow_mut() = Some((naming.token.clone(), key));
        naming
            .phase
            .set(Some(Phase::Unknown("original reply unavailable".into())));
        state.cancel_name();
        state.model.update(|m| {
            m.connected = false;
            m.workspaces.clear();
            m.selected = None;
        });
    });
    assert!(!ui.has_test_id("shared-naming-dialog"));
    let status = ui.labels["Rename status…"];
    assert_eq!(ui.accessibility[&status].role, AccessibilityRole::Button);
    ui.focus(status);
    ui.key("enter");
    assert!(ui.has_test_id("shared-naming-dialog"));
    let (dismissed, key) = identity.borrow().as_ref().unwrap().clone();
    run(&mut ui, move |state| {
        assert!(!state.name_is_current(&dismissed));
        let naming = state.naming.get_untracked().unwrap();
        assert!(state.name_is_current(&naming.token));
        assert!(
            matches!(&naming.capture, crate::nsh::window::rename::Target::Workspace(c) if c.workspace == key)
        );
        assert!(naming.visible.get_untracked());
        assert!(matches!(
            naming.phase.get_untracked(),
            Some(Phase::Unknown(_))
        ));
    });
    assert!(!ui.inputs.values().next().unwrap().editable);
    assert!(ui.accessibility[&ui.labels["Save"]].state.disabled);
}

const BRANCH: &str = "octarium/finch-larch-oak-jade";
const WORKTREE: &str = "finch-larch-oak-jade";

#[derive(Clone, PartialEq, Props)]
struct BranchFactsProps {
    title: String,
}

#[component]
fn BranchFactsFixture(props: BranchFactsProps) -> impl IntoElement {
    let state = ViewState::fixture(CONNECTION.with(|s| s.borrow_mut().take().unwrap()));
    let (mut facts, capture) = model();
    facts.workspaces[0].title = props.title;
    state.select_workspace(capture.workspace.clone());
    let request = state.model.with_untracked(|m| m.request);
    facts.request = request;
    facts.registry_request = Some(request);
    facts.selected = Some(capture.workspace.clone());
    let model: crate::nsh::window::model::Model = facts.into();
    state.model.set(model);
    let git = octarium_ui_git::kernel::GitState::detached_for_test();
    git.seed_summary_for_test(
        capture.workspace,
        octarium_ui_git::reader::WorkspaceGitSummary {
            branch: Some(BRANCH.into()),
            worktree: std::path::Path::new("/tmp").join(WORKTREE),
            linked_worktree: true,
        },
    );
    crate::nsh::window::states::replace_test_git(git);
    let layout = Layout::new(
        &state,
        &crate::nsh::window::pane::projection::Pane::new(&state),
    );
    let settings =
        octarium_ui_settings::view::panel::SettingsPanel::new(Err("isolated header".into()));
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
        SignalEquals::Never,
    );
    view()
        .flex_col()
        .w_full()
        .h_full()
        .child(titlebar(state, layout, settings, copy.read_only()))
}

#[test]
fn branch_and_worktree_follow_the_workspace_title_on_the_header_axis() {
    let peer = peer(|_| None);
    let mut harness = Harness::new(peer.control.clone());
    CONNECTION.with(|s| *s.borrow_mut() = Some(harness.detach()));
    let root = Root::new::<BranchFactsFixture>(|| BranchFactsProps {
        title: "Old name".into(),
    });
    let ui = MenuHarness::without_motion(&root, 1180.0, 700.0);
    let bar = ui.test_ids["shell-titlebar"];
    let id_of = |text: &str| {
        *ui.texts
            .iter()
            .find(|(_, value)| value.as_str() == text)
            .map(|(id, _)| id)
            .unwrap_or_else(|| panic!("missing {text}: {:?}", ui.texts))
    };
    let title = ui.test_ids["shell-titlebar-primary-title"];
    let branch = id_of(BRANCH);
    let worktree = id_of(WORKTREE);
    let theme = ui.labels["Theme"];
    let x = |mut id| {
        let mut x = 0.0;
        while id != bar {
            x += ui.frames[&id].origin.x.0;
            id = ui.parents[&id];
        }
        x
    };
    let right = |id| x(id) + ui.frames[&id].size.width.0;
    let center = |mut id| {
        let mut y = ui.frames[&id].size.height.0 / 2.0;
        while id != bar {
            y += ui.frames[&id].origin.y.0;
            id = ui.parents[&id];
        }
        y
    };
    let height = ui.frames[&bar].size.height.0;
    for metadata in [branch, worktree] {
        assert!(
            (center(metadata) - height / 2.0).abs() <= 0.6,
            "repository facts share the title row"
        );
        assert!(x(metadata) > right(title), "facts follow the title");
    }
    // The measured label follows its branch icon inside the packed group.
    let packed = dimension::BREADCRUMB_GAP
        + dimension::BRANCH_INSET_X
        + dimension::BORDER
        + style::typography::BRANCH.size
        + style::space::XXS
        + 1.0; // Layout pixel snapping.
    assert!(
        x(branch) - right(title) <= packed,
        "the branch group is packed left against the title: gap={} limit={packed}",
        x(branch) - right(title)
    );
    assert!(x(worktree) > x(branch));
    assert!(
        right(worktree) < x(theme),
        "facts stay next to the title instead of drifting into the actions"
    );
}

#[test]
fn long_workspace_title_respects_its_cap_and_shrinks_on_resize() {
    const TITLE: &str = "An extremely long workspace title that would otherwise push the branch badge and worktree name into the right side of the window";
    let peer = peer(|_| None);
    let mut harness = Harness::new(peer.control.clone());
    CONNECTION.with(|s| *s.borrow_mut() = Some(harness.detach()));
    let root = Root::new::<BranchFactsFixture>(|| BranchFactsProps {
        title: TITLE.into(),
    });
    let mut ui = MenuHarness::without_motion(&root, 1440.0, 700.0);
    let measure = |ui: &MenuHarness| {
        let left = |mut id| {
            let mut x = 0.0;
            while id != ui.test_ids["shell-titlebar"] {
                x += ui.frames[&id].origin.x.0;
                id = ui.parents[&id];
            }
            x
        };
        let id_of = |label: &str| *ui.texts.iter().find(|(_, text)| *text == label).unwrap().0;
        let title = ui.test_ids["shell-titlebar-primary-title"];
        assert_eq!(ui.texts[&title], TITLE);
        let worktree = id_of(WORKTREE);
        let width = ui.frames[&title].size.width.0;
        assert!(left(title) + width <= left(id_of(BRANCH)));
        assert!(left(worktree) + ui.frames[&worktree].size.width.0 < left(ui.labels["Theme"]));
        width
    };
    let wide = measure(&ui);
    assert!(wide <= 320.5, "title width was {wide}");

    ui.core
        .set_viewport(nsh_core::Size::new(px(580.0), px(700.0)));
    ui.settle();
    let narrow = measure(&ui);
    assert!(narrow > 0.0 && narrow < wide, "{wide} -> {narrow}");
}
