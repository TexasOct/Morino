//! Mount the production toolbar, not a second implementation of its choices.
use std::{cell::RefCell, rc::Rc};

use octarium_api::{BackendId, ServiceId, SessionKey, WorkspaceKey, commands::ModelChoice};
use octarium_domain::{
    RuntimeState, SessionId,
    session::DraftMode,
    workspace::{ProjectId, WorkspaceId},
};
use octarium_i18n::I18n;

use super::*;
use crate::{
    composer::{
        edits::EditAck,
        port::SessionPort,
        protocol::{EditorEvent, EditorSnapshot, EventKind as EditorKind, Selection},
    },
    controller::{
        AgentIntent, DecisionIntent, DiscoveryIntent, RemoveAttachment, SendIntent, StopIntent,
    },
    reading::row::{RowRecord, SessionRow},
};

#[derive(Clone)]
struct TestModel {
    workspace: WorkspaceKey,
    service: ServiceId,
    rows: Vec<SessionRow>,
    error: Option<String>,
}
impl ComposerModel for TestModel {
    fn request(&self) -> u64 {
        1
    }
    fn connected(&self) -> bool {
        true
    }
    fn workspace(&self) -> Option<&WorkspaceKey> {
        Some(&self.workspace)
    }
    fn service(&self) -> Option<&ServiceId> {
        Some(&self.service)
    }
    fn sessions(&self) -> &[SessionRow] {
        &self.rows
    }
    fn permission_submission(&self) -> u64 {
        0
    }
    fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
    fn set_error(&mut self, error: String) {
        self.error = Some(error);
    }
}

#[derive(Default)]
struct Port(RefCell<Vec<SettingsSubmission>>);
impl SessionPort for Port {
    fn edit(&self, _: SessionKey, _: DraftMode, _: u64, _: u64, _: String) -> Result<u64, String> {
        Err("not used".into())
    }
    fn take_applied_edits(&self) -> Vec<EditAck> {
        Vec::new()
    }
    fn acknowledge_binding(&self, _: u64, _: SessionKey, _: u64, _: u64) -> Result<(), String> {
        Ok(())
    }
    fn send(&self, _: u64, _: SendIntent) -> Result<(), String> {
        Err("not used".into())
    }
    fn stop_work(&self, _: u64, _: StopIntent) -> Result<(), String> {
        Err("not used".into())
    }
    fn remove_attachment(&self, _: RemoveAttachment) -> Result<(), String> {
        Err("not used".into())
    }
    fn discover_commands(&self, _: u64, _: DiscoveryIntent) -> Result<(), String> {
        Err("not used".into())
    }
    fn decide(&self, _: u64, _: DecisionIntent) -> Result<(), String> {
        Err("not used".into())
    }
    fn new_agent_session(&self, _: u64, _: AgentIntent) -> Result<(), String> {
        Err("not used".into())
    }
    fn session_settings(&self, intent: SettingsSubmission) -> Result<(), String> {
        self.0.borrow_mut().push(intent);
        Ok(())
    }
}

#[derive(Clone)]
struct FixtureState {
    composer: Composer<TestModel>,
    model: Signal<TestModel>,
    port: Rc<Port>,
    search_label: String,
    trigger_label: String,
    no_match: String,
    hint: String,
}
type EngineAction = Box<dyn FnOnce()>;
thread_local! {
    static FIXTURE: RefCell<Option<FixtureState>> = const { RefCell::new(None) };
    static ENGINE_ACTION: RefCell<Option<EngineAction>> = const { RefCell::new(None) };
}

#[component]
fn SearchFixture() -> impl IntoElement {
    let workspace = WorkspaceKey {
        backend: BackendId::parse("picker-test").unwrap(),
        workspace: WorkspaceId::parse("workspace").unwrap(),
    };
    let key = SessionKey {
        workspace: workspace.clone(),
        session: SessionId::new("session"),
    };
    let service = ServiceId {
        backend: workspace.backend.clone(),
        epoch: 1,
    };
    let target = AgentTarget {
        service: service.clone(),
        session: key.clone(),
        incarnation: 1,
        generation: Some(1),
        revision: 1,
        connection: 1,
        project: ProjectId::from_persisted_path(std::path::Path::new("/picker-test")).unwrap(),
    };
    let choices = (0..24)
        .map(|i| {
            let provider = if i < 12 { "north" } else { "south" };
            let mut choice = SettingChoice::new(
                format!("{provider}/model-{i}"),
                format!("Advertised model {i}"),
                SettingAction::Settings(SettingsIntent::Model(ModelChoice::new(
                    provider,
                    format!("model-{i}"),
                ))),
            );
            choice.group = Some(provider.into());
            choice.description = Some(format!("Description {i}"));
            choice.aria_label = Some(format!("choice {i}"));
            choice.selected = i == 0;
            choice
        })
        .collect();
    let mut row = SessionRow::from_record(RowRecord {
        reading_namespace: 0,
        key: key.clone(),
        title: "session".into(),
        state: RuntimeState::Dormant,
        revision: 1,
        generation: Some(1),
        incarnation: Some(1),
        transcript: Default::default(),
        composer: Default::default(),
        completion: Default::default(),
        agent: Default::default(),
        session_settings: Default::default(),
        subagents: Default::default(),
        stop: Default::default(),
        queue: Default::default(),
        recovery_status: String::new(),
        permissions: vec![],
        permission_timeout: None,
        history_error: None,
    });
    let settings = std::sync::Arc::make_mut(&mut row.session_settings);
    settings.target = Some(target);
    settings.enabled = true;
    settings.model = Some(SettingControl::new("Advertised model 0", true, choices));
    let model = signal_with(
        TestModel {
            workspace,
            service,
            rows: vec![row],
            error: None,
        },
        SignalEquals::Never,
    );
    let port = Rc::new(Port::default());
    let composer = Composer::new(model, signal(Some(key)), Some(port.clone()), Rc::new(|| {}));
    composer.start();
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(Default::default()))),
        SignalEquals::Never,
    )
    .read_only();
    FIXTURE.set(Some(FixtureState {
        composer: composer.clone(),
        model,
        port,
        search_label: tr(copy, MessageId::SessionModelSearch, &[]),
        trigger_label: tr(
            copy,
            MessageId::SessionModelSelect,
            &[("model", UiValue::Text("Advertised model 0".into()))],
        ),
        no_match: tr(copy, MessageId::SessionModelsNoMatch, &[]),
        hint: tr(copy, MessageId::SessionModelKeys, &[]),
    }));
    // Reported on every render so a test can see what the composer owns.
    let query = composer.picker_search().query();
    view()
        .label("test engine action")
        .on_press(|| {
            if let Some(action) = ENGINE_ACTION.take() {
                action();
            }
        })
        .child(toolbar(composer, copy))
        .child(
            text(move || format!("query:{}", query.get()))
                .label("test query")
                .modern_type(typography::UI),
        )
}

fn mounted() -> (MenuHarness, FixtureState) {
    mounted_with_culling(false)
}

fn mounted_with_culling(culling: bool) -> (MenuHarness, FixtureState) {
    let viewport = nsh_core::Size::new(Points(390.0), Points(500.0));
    let mut core = Core::new(ApproxTextEngine, viewport);
    // Inventory assertions inspect every actual row; reachability tests also
    // exercise the native default of mounting only nearby scroll contents.
    core.set_content_culling(culling);
    core.set_environment(nsh_core::element::Environment {
        window: viewport,
        os: nsh_core::platform::Os::MacOs,
        idiom: nsh_core::platform::Idiom::Desktop,
        ..Default::default()
    });
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<SearchFixture>(|| ()));
    let mut app = MenuHarness {
        core,
        labels: Default::default(),
        scrolls: Default::default(),
        texts: Default::default(),
        inputs: Default::default(),
        roles: Default::default(),
        styles: Default::default(),
        parents: Default::default(),
        focused: None,
        keys: Default::default(),
    };
    app.settle();
    let state = FIXTURE.take().unwrap();
    let composer = state.composer.clone();
    in_engine(&mut app, move || {
        let proposal = composer
            .editor_proposal()
            .expect("production binding proposal");
        composer.editor_event(&EditorEvent {
            kind: EditorKind::Adopted,
            request_id: Some(proposal.request.request_id),
            source: Some(proposal.source),
            authority_request: Some(proposal.authority_request),
            current: EditorSnapshot {
                text: proposal.request.text,
                selection: Selection::default(),
                editable: proposal.request.editable,
            },
            marked: false,
        });
        assert!(
            composer.permission_source().is_some(),
            "actual adoption enables the advertised controls"
        );
    });
    let trigger = *app
        .labels
        .get(&state.trigger_label)
        .unwrap_or_else(|| panic!("model trigger missing: {:?}", app.labels));
    app.core.component_event(
        trigger,
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    );
    app.settle();
    (app, state)
}
fn in_engine(app: &mut MenuHarness, action: impl FnOnce() + 'static) {
    ENGINE_ACTION.set(Some(Box::new(action)));
    app.core.component_event(
        app.labels["test engine action"],
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    );
    app.settle();
    assert!(
        ENGINE_ACTION.take().is_none(),
        "engine action was dispatched"
    );
}
fn query(app: &mut MenuHarness, label: &str, value: &str) {
    let id = *app
        .labels
        .get(label)
        .expect("production Model menu needs a native search input");
    assert!(app.inputs.contains(&id), "search is a real native Input");
    app.core.input_changed(id, value, 1);
    app.core.component_event(
        id,
        nsh_core::EventKind::ChangeText,
        &nsh_core::EventPayload::Text {
            text: value.into(),
            count: 1,
        },
    );
    app.settle();
}
fn ancestors(app: &MenuHarness, mut id: nsh_core::NodeId) -> Vec<nsh_core::NodeId> {
    let mut out = Vec::new();
    while let Some(parent) = app.parents.get(&id).copied() {
        out.push(parent);
        id = parent;
    }
    out
}

/// The nearest scroll region around each advertised row. Menu's outer viewport
/// also contains the rows, so only the innermost ancestor counts as the rows' region.
fn rows_viewports(app: &MenuHarness) -> Vec<nsh_core::NodeId> {
    let mut found = std::collections::HashSet::new();
    for (id, role) in &app.roles {
        if *role == AccessibilityRole::MenuItemRadio {
            found.extend(
                ancestors(app, *id)
                    .into_iter()
                    .find(|anc| app.scrolls.contains(anc)),
            );
        }
    }
    found.into_iter().collect()
}

/// Search field and key hint stay outside the rows' scroll region, so they
/// remain visible while the advertised list scrolls.
fn assert_search_chrome_pinned(app: &MenuHarness, state: &FixtureState) {
    let rows = rows_viewports(app);
    assert!(!rows.is_empty(), "advertised rows scroll inside the menu");
    let input = app.labels[&state.search_label];
    let hint = app
        .texts
        .iter()
        .find(|(_, text)| **text == state.hint)
        .map(|(id, _)| *id)
        .expect("key hint is mounted");
    for viewport in rows {
        assert!(
            !ancestors(app, input).contains(&viewport),
            "search field must not scroll away with the rows"
        );
        assert!(
            !ancestors(app, hint).contains(&viewport),
            "key hint must not scroll away with the rows"
        );
    }
}

fn choice_count(app: &MenuHarness) -> usize {
    app.roles
        .values()
        .filter(|role| **role == AccessibilityRole::MenuItemRadio)
        .count()
}

#[test]
fn production_model_search_filters_actual_ids_labels_and_groups_and_clears() {
    let (mut app, state) = mounted();
    assert_eq!(
        choice_count(&app),
        24,
        "do not truncate advertised inventory"
    );
    query(&mut app, &state.search_label, "  SOUTH  ");
    assert_eq!(choice_count(&app), 12);
    assert!(!app.labels.contains_key("north"));
    assert!(app.labels.contains_key("south"));
    assert!(
        !app.labels.contains_key("choice 0"),
        "removed nodes must not leave cached test labels"
    );
    query(&mut app, &state.search_label, "north/model-3");
    assert_eq!(choice_count(&app), 1);
    assert!(app.labels.contains_key("choice 3"));
    query(&mut app, &state.search_label, "Advertised model 22");
    assert_eq!(choice_count(&app), 1);
    assert!(app.labels.contains_key("choice 22"));
    query(&mut app, &state.search_label, "missing-provider");
    assert_eq!(choice_count(&app), 0);
    assert!(app.texts.values().any(|text| text == &state.no_match));
    query(&mut app, &state.search_label, "");
    assert_eq!(choice_count(&app), 24);
    assert_search_chrome_pinned(&app, &state);
    assert!(
        state.port.0.borrow().is_empty(),
        "search never submits settings"
    );
}

#[test]
fn filtering_submits_the_original_advertised_choice_not_a_relabelled_row() {
    let (mut app, state) = mounted();
    query(&mut app, &state.search_label, "south/model-23");
    let item = app.labels["choice 23"];
    app.core.component_event(
        item,
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    );
    app.settle();
    let submitted = state.port.0.borrow();
    assert_eq!(submitted.len(), 1);
    let SettingsInput::Choice { slot, choice } = &submitted[0].input else {
        panic!("advertised choice submission")
    };
    assert_eq!(*slot, SettingsSlot::Model);
    assert_eq!(choice.id, "south/model-23");
    assert_eq!(choice.group.as_deref(), Some("south"));
    assert!(submitted[0].submission > 0);
}

#[test]
fn filtered_stale_target_cannot_submit_after_the_published_incarnation_changes() {
    let (mut app, state) = mounted();
    query(&mut app, &state.search_label, "south/model-23");
    let item = app.labels["choice 23"];
    in_engine(&mut app, move || {
        state.model.update(|model| {
            model.rows[0].incarnation = Some(2);
            std::sync::Arc::make_mut(&mut model.rows[0].session_settings)
                .target
                .as_mut()
                .unwrap()
                .incarnation = 2;
        });
    });
    app.core.component_event(
        item,
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    );
    app.settle();
    assert!(state.port.0.borrow().is_empty());
}

#[test]
fn model_search_matches_the_reference_inset_field_and_focus_border() {
    let (mut app, state) = mounted();
    let input = app.labels[&state.search_label];
    let field = app.parents[&input];
    let rest = app.styles[&field].clone();
    assert_eq!(rest.border_radius, Points(5.625));
    assert_ne!(rest.background_color, nsh_core::Color::TRANSPARENT);
    let field_frame = app.core.measure(field).expect("search field layout");
    let input_frame = app.core.measure(input).expect("native search layout");
    assert!(
        (field_frame.frame.size.height.0 - 33.5).abs() <= 1.0,
        "reference 15pt line plus 8.25pt vertical padding and 1pt borders: {field_frame:?}"
    );
    assert_eq!(
        app.styles[&input].background_color,
        nsh_core::Color::TRANSPARENT
    );
    assert!(input_frame.page.x.0 > field_frame.page.x.0);
    // The popup puts the keyboard in its own field: Menu only focuses its
    // trigger and its rows, so typing after opening would never reach search.
    assert_eq!(
        app.focused,
        Some(input),
        "an open Model menu focuses its search field"
    );
    input_key(&mut app, "down");
    assert_ne!(
        app.styles[&field].borders.uniform(),
        rest.borders.uniform(),
        "a field that lost the keyboard drops its input border"
    );
    assert_eq!(app.styles[&field].background_color, rest.background_color);
    focus_search(&mut app, &state.search_label);
    assert_eq!(app.styles[&field].borders.uniform(), rest.borders.uniform());
    assert!(state.port.0.borrow().is_empty());
}

#[test]
fn typed_model_search_survives_a_composer_render_and_reopens_empty() {
    let (mut app, state) = mounted();
    query(&mut app, &state.search_label, "north/model-3");
    assert_eq!(choice_count(&app), 1);
    assert!(
        app.texts.values().any(|text| text == "query:north/model-3"),
        "the composer owns the query, not the popup: {:?}",
        app.texts
    );
    input_key(&mut app, "escape");
    let trigger = app.labels[&state.trigger_label];
    app.core.component_event(
        trigger,
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    );
    app.settle();
    assert_eq!(
        choice_count(&app),
        24,
        "a reopened menu starts from an unfiltered field"
    );
    assert!(
        app.texts.values().any(|text| text == "query:"),
        "a closed menu forgets its query: {:?}",
        app.texts
    );
    assert!(state.port.0.borrow().is_empty());
}

fn focus_search(app: &mut MenuHarness, label: &str) -> nsh_core::NodeId {
    let id = app.labels[label];
    if let Some(previous) = app.focused.replace(id) {
        app.core.set_states(previous, 0);
        app.core.component_event(
            previous,
            nsh_core::EventKind::Blur,
            &nsh_core::EventPayload::None,
        );
    }
    app.core.set_states(id, nsh_core::tailwind::state::FOCUSED);
    app.core.component_event(
        id,
        nsh_core::EventKind::Focus,
        &nsh_core::EventPayload::None,
    );
    app.settle();
    id
}

fn input_binding(app: &MenuHarness, key: &str) -> Option<u32> {
    app.keys
        .find(
            nsh_core::keymap::Keystroke::parse_with(key, true).unwrap(),
            true,
            false,
        )
        .fired()
}

fn input_key(app: &mut MenuHarness, key: &str) {
    let binding = input_binding(app, key).expect("search input key binding");
    assert!(app.core.component_event(
        nsh_core::ROOT_ID,
        nsh_core::EventKind::KeyCommand,
        &nsh_core::EventPayload::Value(nsh_core::PayloadValue::Number(binding as f64))
    ));
    app.settle();
}

fn composition(app: &mut MenuHarness, input: nsh_core::NodeId, composing: bool) {
    app.core.component_event(
        input,
        nsh_core::EventKind::CompositionChange,
        &nsh_core::EventPayload::Map(vec![
            ("composing", nsh_core::PayloadValue::Bool(composing)),
            (
                "text",
                nsh_core::PayloadValue::Str(if composing {
                    "sou".into()
                } else {
                    String::new()
                }),
            ),
        ]),
    );
    app.settle();
}

#[test]
fn native_search_arrows_reveal_filtered_original_choice_with_default_culling() {
    let (mut app, state) = mounted_with_culling(true);
    query(&mut app, &state.search_label, "south/model-23");
    focus_search(&mut app, &state.search_label);
    input_key(&mut app, "down");
    let item = app.labels["choice 23"];
    assert_eq!(app.focused, Some(item));
    let row = app.core.measure(item).expect("filtered row layout");
    for viewport in &app.scrolls {
        let bounds = app.core.measure(*viewport).expect("Menu viewport");
        assert!(row.page.y.0 >= bounds.page.y.0 - 0.6);
        assert!(
            row.page.y.0 + row.frame.size.height.0
                <= bounds.page.y.0 + bounds.frame.size.height.0 + 0.6
        );
    }
    app.key("enter");
    assert_eq!(state.port.0.borrow().len(), 1);
    assert_eq!(app.focused, Some(app.labels[&state.trigger_label]));
}

#[test]
fn native_search_keeps_committed_text_before_composition_end_without_stealing_arrows() {
    let (mut app, state) = mounted();
    let input = focus_search(&mut app, &state.search_label);
    composition(&mut app, input, true);
    assert!(
        input_binding(&app, "down").is_none(),
        "IME retains candidate navigation"
    );
    query(&mut app, &state.search_label, "south/model-23");
    assert_eq!(
        choice_count(&app),
        1,
        "committed ChangeText precedes Composition(false)"
    );
    assert_eq!(app.focused, Some(input));
    assert!(state.port.0.borrow().is_empty());
    composition(&mut app, input, false);
    input_key(&mut app, "down");
    assert_eq!(app.focused, Some(app.labels["choice 23"]));
}

#[test]
fn escape_from_native_search_closes_menu_and_returns_focus_without_submission() {
    use std::time::{Duration, SystemTime};

    let clock = nsh_core::time::Clock::manual(SystemTime::UNIX_EPOCH);
    let _entered = clock.enter();
    let (mut app, state) = mounted();
    focus_search(&mut app, &state.search_label);
    input_key(&mut app, "escape");
    assert_eq!(app.focused, Some(app.labels[&state.trigger_label]));
    clock.advance_to(clock.now() + Duration::from_millis(250));
    app.settle();
    assert!(!app.labels.contains_key(&state.search_label));
    assert!(state.port.0.borrow().is_empty());
}

#[test]
fn model_trigger_hides_trailing_provider_suffix_without_altering_plain_names() {
    assert_eq!(
        super::model_trigger_display("Gemini 4 Hydrogen · Antigravity (local agy CLI)"),
        "Gemini 4 Hydrogen"
    );
    assert_eq!(
        super::model_trigger_display("Advertised model 0"),
        "Advertised model 0"
    );
    assert_eq!(super::model_trigger_display(" · Provider"), " · Provider");
    assert_eq!(super::model_trigger_display("Model · "), "Model · ");

    let (mut app, state) = mounted();
    let full = "Gemini 4 Hydrogen · Antigravity (local agy CLI)";
    in_engine(&mut app, move || {
        state.model.update(|model| {
            let settings = std::sync::Arc::make_mut(&mut model.rows[0].session_settings);
            settings.model.as_mut().unwrap().value = full.into();
        });
    });
    assert!(app.texts.values().any(|text| text == "Gemini 4 Hydrogen"));
    assert!(!app.texts.values().any(|text| text == full));
}
