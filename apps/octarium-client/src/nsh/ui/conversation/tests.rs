use std::{cell::Cell, rc::Rc};

use octarium_api::{BackendId, SessionKey, WorkspaceKey};
use octarium_domain::{SessionId, session::message::MessageRole, workspace::WorkspaceId};
use octarium_ui_message::{
    groups::ActivityGroups,
    input::{TranscriptRead, TranscriptRevision},
    locale::SessionLocale,
    presentation::Presentation,
    rows::{self, TranscriptRow},
};
use octarium_ui_sessions::transcript::{
    HistoryTrigger, ReadingSource, transcript, transcript_with_handoff_autofill,
};

use super::*;

fn source(name: &str) -> ReadingSource {
    (
        SessionKey {
            workspace: WorkspaceKey {
                backend: BackendId::parse("reading-updates").unwrap(),
                workspace: WorkspaceId::parse("workspace").unwrap(),
            },
            session: SessionId::new(name),
        },
        Some(1),
        Some(1),
    )
}

fn projected(namespace: u64) -> Vec<TranscriptRow> {
    projected_with_roles(namespace, [MessageRole::User, MessageRole::Assistant])
}

pub(in crate::nsh) fn projected_with_roles(
    namespace: u64,
    roles: impl IntoIterator<Item = MessageRole>,
) -> Vec<TranscriptRow> {
    use octarium_domain::{
        ConversationState, TimelineItem,
        session::message::{ContentBlock, NormalizedMessage},
    };
    let mut state = ConversationState::default();
    for (index, role) in roles.into_iter().enumerate() {
        state
            .timeline
            .push(TimelineItem::HistoryMessage(NormalizedMessage::new(
                role,
                vec![ContentBlock::Text(format!("Synthetic reading {index}"))],
                serde_json::Value::Null,
            )));
    }
    let mut presentation = Presentation::default();
    let read = TranscriptRead::new(
        &state.timeline,
        state.streaming.as_ref(),
        state.streaming_hidden,
        &state.phase,
        &state.activities,
        TranscriptRevision::Canonical(1),
        TranscriptRevision::NoStream,
        None,
        None,
        &[],
        state.work_started_at,
    );
    presentation.update_read(read, |_, _| true);
    let mut groups = ActivityGroups::default();
    groups.rebuild(&presentation.rows, |_| false);
    rows::project(
        namespace,
        &groups,
        &SessionLocale::new(Default::default()),
        None,
    )
}

#[component]
fn ColdReading() -> impl IntoElement {
    use crate::nsh::{
        ui::shell::layout::Layout,
        window::{
            ViewState,
            pane::projection::Pane,
            tests::session_hosts::{Mailbox, fixture_session},
        },
    };
    let state = ViewState::fixture_unavailable();
    state
        .sessions_window()
        .set_port(Some(Rc::new(Mailbox::default())));
    provide_context(crate::nsh::ui::notifications::Notifications::new());
    let copy = signal_with(
        Rc::new(std::cell::RefCell::new(octarium_i18n::I18n::new(
            Default::default(),
        ))),
        SignalEquals::Never,
    );
    state.attach_copy(copy.read_only());
    let host = fixture_session(&state, octarium_ui_window::dock::tiling::LeafId(0));
    state.model.update(|model| {
        model.sessions[0].transcript = std::sync::Arc::new(projected(rows::next_namespace()));
        model.status = crate::nsh::window::model::Status::Observing;
    });
    let pane = Pane::new(&state);
    let layout = Layout::new(&state, &pane);
    let visible = signal(false);
    view()
        .w_full()
        .h_full()
        .child(
            view()
                .optional_label(Some("Toggle reading".into()))
                .on_press(move || {
                    visible.set(!visible.get_untracked());
                }),
        )
        .child(crate::nsh::ui::conversation::conversation(
            state,
            layout,
            computed(move || visible.get()),
            Some(host),
            computed(|| None),
            copy.read_only(),
        ))
}

#[test]
fn cold_mount_skips_transcript_and_parking_preserves_scroll_and_composer_nodes() {
    use nsh_core::element::Root;

    use crate::nsh::ui::shell::menu::tests::MenuHarness;
    let mut app = MenuHarness::new(&Root::new::<ColdReading>(|| ()), 1180., 780.);
    let cold_scrolls = app.vertical_scrolls.clone();
    let composers = app.components.clone();
    assert!(
        !composers.is_empty(),
        "composer must mount even for a cold reading"
    );
    let toggle = app.labels["Toggle reading"];
    let toggle_reading = |app: &mut MenuHarness| {
        assert!(app.core.component_event(
            toggle,
            nsh_core::EventKind::Press,
            &nsh_core::EventPayload::None
        ));
        app.settle();
    };
    toggle_reading(&mut app);
    let reading: Vec<_> = app
        .vertical_scrolls
        .difference(&cold_scrolls)
        .copied()
        .collect();
    assert_eq!(
        reading.len(),
        1,
        "first visit mounts exactly one reading scroll"
    );
    let nodes = app.parents.clone();
    for _ in 0..4 {
        app.updates.clear();
        toggle_reading(&mut app);
        assert!(app.vertical_scrolls.contains(&reading[0]));
        assert_eq!(app.components, composers, "composer custody changed");
        assert_eq!(
            app.parents, nodes,
            "parking/reveal replaced mounted reading nodes"
        );
        assert!(
            !app.updates
                .iter()
                .any(|(_, kind)| *kind == "delete" || *kind == "create")
        );
    }
}

#[component]
fn WaitingForDetail() -> impl IntoElement {
    waiting_fixture(false)
}

#[component]
fn WaitingWithCachedDetail() -> impl IntoElement {
    waiting_fixture(true)
}

fn fixture_preview(
    key: SessionKey,
    service: octarium_api::ServiceId,
    since: std::time::Instant,
) -> octarium_ui_sessions::viewport_cache::Preview {
    use octarium_api::snapshots::ViewportSource;
    use octarium_ui_message::transcripts::{
        CapturedProse, CapturedRow, CapturedViewport, ProseLocation, ProseSpeaker,
    };
    use octarium_ui_sessions::viewport_cache::{Cache, Preview};

    let anchor = ProseLocation {
        entry_id: "cached-entry".into(),
        block_index: 0,
    };
    let capture = CapturedViewport {
        following: Some(false),
        bookmark: None,
        rows: vec![CapturedRow {
            speaker: ProseSpeaker::User,
            blocks: vec![CapturedProse {
                location: anchor.clone(),
                text: "Verified cached prose".into(),
            }],
        }],
        anchor,
        intra: 0.0,
    };
    let source = ViewportSource {
        service,
        publication: std::num::NonZeroU64::MIN,
    };
    let mut cache = Cache::memory();
    cache.capture(&key, &capture, &source);
    Preview {
        entry: cache.get(&key).expect("test preview is a valid excerpt"),
        since,
        verified_at: std::time::Instant::now(),
        mounted: Default::default(),
    }
}

fn waiting_fixture(cached: bool) -> impl IntoElement {
    use crate::{
        nsh::window::{
            model::Status,
            pane::projection::Pane,
            tests::session_hosts::{Mailbox, fixture_session},
        },
        runtime::tests::files_create::Harness,
    };
    use octarium_ui_sessions::history::projection::HistoryView;
    let mut state = ViewState::fixture_unavailable();
    state
        .sessions_window()
        .set_port(Some(Rc::new(Mailbox::default())));
    let copy = signal_with(
        Rc::new(std::cell::RefCell::new(octarium_i18n::I18n::new(
            octarium_domain::settings::locale::SupportedLocale::EnUs,
        ))),
        SignalEquals::Never,
    );
    state.attach_copy(copy.read_only());
    let host = fixture_session(&state, octarium_ui_window::dock::tiling::LeafId(0));
    let key = host.id.key.clone();
    // Only the fixture publishes detail; no worker may race the baseline button.
    let (connection, _) = Harness::new().detach();
    state.model.update(|model| {
        model.status = Status::Observing;
        if cached {
            let service = model.service.clone().unwrap();
            let since = connection
                .feature::<crate::nsh::window::SessionsHandle>()
                .expect("sessions feature installed")
                .set_fixture_visible(model.request, &service, &key);
            model
                .viewport_previews
                .insert(key.clone(), fixture_preview(key.clone(), service, since));
        }
    });
    state.connection = Some(Rc::new(connection));
    let model = state.model;
    let layout = Layout::new(&state, &Pane::new(&state));
    let baseline = |initial_loading| HistoryView {
        initial_loading,
        status: octarium_ui_sessions::history::HistoryStatus {
            load: octarium_ui_sessions::history::HistoryLoad::NotLoaded,
            stale: false,
            pages: 0,
            has_older: false,
            has_newer: false,
            cached_bytes: 0,
            cache_revision: 0,
            reader_revision: 1,
        },
        join: octarium_ui_message::transcripts::HistoryJoin::NoBoundary,
        has_earlier: false,
        navigation: Default::default(),
    };
    let pending_key = key.clone();
    view()
        .flex_col()
        .w_full()
        .h_full()
        .child(
            view()
                .optional_label(Some("Publish detail baseline".into()))
                .on_press(move || {
                    model.update(|model| {
                        model.history.insert(key.clone(), baseline(false));
                    });
                }),
        )
        .child(
            view()
                .optional_label(Some("Begin detail history load".into()))
                .on_press(move || {
                    model.update(|model| {
                        model.history.insert(pending_key.clone(), baseline(true));
                    })
                }),
        )
        .child(conversation(
            state,
            layout,
            computed(|| true),
            Some(host),
            computed(|| None),
            copy.read_only(),
        ))
}

#[test]
fn empty_detail_first_frame_keeps_the_composer_in_place() {
    use nsh_core::element::Root;

    use crate::nsh::ui::shell::menu::tests::MenuHarness;

    let mut app = MenuHarness::new(&Root::new::<WaitingForDetail>(|| ()), 1180., 780.);
    let editors = app.components.clone();
    assert_eq!(editors.len(), 1, "expected the retained composer");
    let editor = *editors.keys().next().unwrap();
    let editor_y = |app: &MenuHarness| app.core.measure(editor).unwrap().page.y.0;
    let before = editor_y(&app);
    let (&loading, _) = app
        .texts
        .iter()
        .find(|(_, text)| *text == "Loading messages…")
        .expect("expected a loading state while detail is pending");
    let loading_y = app.core.measure(loading).unwrap().page.y.0;
    assert!(loading_y > 120. && loading_y < before - 120.);
    let scrolls = app.vertical_scrolls.clone();
    app.press("Publish detail baseline");
    assert!(!app.texts.values().any(|text| text == "Loading messages…"));
    assert!(!app.texts.values().any(|text| text == "No conversation yet"));
    assert_eq!(app.components, editors, "first detail replaced the editor");
    assert_eq!(app.vertical_scrolls.difference(&scrolls).count(), 1);
    assert!(
        before > 390.,
        "composer must remain near the bottom before detail: {before}pt"
    );
    let drift = editor_y(&app) - before;
    assert!(
        drift.abs() < 1.,
        "first detail moved the composer by {drift}pt"
    );
}

#[test]
fn verified_preview_occupies_the_body_until_live_detail_without_moving_composer() {
    use nsh_core::element::Root;

    use crate::nsh::ui::shell::menu::tests::MenuHarness;

    let mut app = MenuHarness::new(&Root::new::<WaitingWithCachedDetail>(|| ()), 1180., 780.);
    let editors = app.components.clone();
    let editor = *editors.keys().next().unwrap();
    let y = |app: &MenuHarness| app.core.measure(editor).unwrap().page.y.0;
    let before = y(&app);
    let reading_scrolls = |app: &MenuHarness| {
        app.vertical_scrolls
            .iter()
            .filter(|&&id| {
                app.core
                    .measure(id)
                    .is_some_and(|bounds| bounds.frame.size.height.0 > 300.0)
            })
            .count()
    };
    assert_eq!(reading_scrolls(&app), 1);
    assert!(
        app.texts
            .iter()
            .any(|(&id, text)| text == "Verified cached prose"
                && app.core.measure(id).is_some_and(|bounds| {
                    bounds.frame.size.width.0 > 0.0 && bounds.frame.size.height.0 > 0.0
                }))
    );
    assert!(
        !app.texts
            .values()
            .any(|text| text == "Loading messages…" || text == "No conversation yet")
    );
    app.press("Begin detail history load");
    assert!(
        app.texts
            .values()
            .any(|text| text == "Verified cached prose")
    );
    assert!(!app.texts.values().any(|text| text == "No conversation yet"));
    assert_eq!(reading_scrolls(&app), 1);
    assert_eq!(app.components, editors);
    app.press("Publish detail baseline");
    assert!(
        !app.texts
            .values()
            .any(|text| text == "Verified cached prose")
    );
    assert!(!app.texts.values().any(|text| text == "No conversation yet"));
    assert_eq!(reading_scrolls(&app), 1);
    assert_eq!(app.components, editors);
    assert!((y(&app) - before).abs() < 1.0);
}

#[component]
fn LiveAfterPreview() -> impl IntoElement {
    use octarium_ui_message::navigation::{NavigationView, ViewportAnchor};

    let namespace = rows::next_namespace();
    let rows = projected_with_roles(namespace, std::iter::repeat_n(MessageRole::User, 24));
    let source = (source("handoff").0, None, Some(namespace));
    let row = rows[6].id;
    let transcript_source = source.clone();
    let copy = signal_with(
        Rc::new(std::cell::RefCell::new(octarium_i18n::I18n::new(
            Default::default(),
        ))),
        SignalEquals::Never,
    );
    view()
        .w_full()
        .h_full()
        .flex_col()
        .child(transcript_with_handoff_autofill(
            source,
            TranscriptContext {
                source: computed(move || Some(transcript_source.clone())),
                rows: computed(move || rows.clone()),
                reading: ReadingState::new(element_ref()),
                active: None,
                paging: None,
                message_navigation: Some(MessageNavigation::new(
                    computed(|| Some(NavigationView::default())),
                    computed(|| None),
                    |_| {},
                )),
                inset: computed(|| 0.0),
                copy: copy.read_only(),
            },
            Some(ViewportAnchor { row, intra: 0.0 }),
            history_feedback,
        ))
}

#[test]
fn mounted_live_handoff_restores_a_middle_row_instead_of_following_the_tail() {
    use nsh_core::element::Root;

    use crate::nsh::ui::shell::menu::tests::MenuHarness;

    let app = MenuHarness::new(&Root::new::<LiveAfterPreview>(|| ()), 900., 500.);
    let scroll = *app.vertical_scrolls.iter().next().expect("live scroll");
    let viewport = app.core.measure(scroll).unwrap();
    let y = app
        .texts
        .iter()
        .find_map(|(&id, text)| {
            (text == "Synthetic reading 6")
                .then(|| app.core.measure(id))
                .flatten()
        })
        .expect("anchor should be mounted in the restored window")
        .page
        .y
        .0;
    assert!(
        y >= viewport.page.y.0 && y < viewport.page.y.0 + 80.,
        "anchor at {y}, viewport starts at {}",
        viewport.page.y.0
    );
}

thread_local! {
    static PAGING_REQUESTS: Cell<usize> = const { Cell::new(0) };
    static NEWER_REQUESTS: Cell<usize> = const { Cell::new(0) };
}

const OLDER_ROWS: usize = 8;
const INITIAL_ROWS: usize = 16;

fn paging_rows(namespace: u64) -> [Vec<TranscriptRow>; 3] {
    let complete = projected_with_roles(
        namespace,
        [MessageRole::User, MessageRole::Assistant]
            .into_iter()
            .cycle()
            .take(OLDER_ROWS + INITIAL_ROWS + 1),
    );
    [
        complete[OLDER_ROWS..OLDER_ROWS + INITIAL_ROWS].to_vec(),
        complete[OLDER_ROWS..].to_vec(),
        complete,
    ]
}

#[component]
fn PagingReading() -> impl IntoElement {
    paging_fixture(false, false, false, None)
}

#[component]
fn ShortPagingReading() -> impl IntoElement {
    paging_fixture(true, false, false, None)
}

#[component]
fn FollowingReading() -> impl IntoElement {
    paging_fixture(false, true, false, None)
}

#[component]
fn AutofillReading() -> impl IntoElement {
    paging_fixture(true, true, true, None)
}

thread_local! {
    static RESUME_COUNT: Cell<usize> = const { Cell::new(0) };
}

#[component]
fn ScrollToTailReading() -> impl IntoElement {
    use octarium_ui_message::navigation::Navigation;

    let navigation = MessageNavigation::new(computed(|| None), computed(|| None), |action| {
        assert!(matches!(action, Navigation::Follow(true)));
        RESUME_COUNT.with(|count| count.set(count.get() + 1));
    });
    paging_fixture(false, false, true, Some(navigation))
}

fn paging_fixture(
    short: bool,
    following: bool,
    autofill: bool,
    navigation: Option<MessageNavigation>,
) -> impl IntoElement {
    let captured = source("paging");
    let transcript_source = captured.clone();
    let [original, appended, prepended] = paging_rows(rows::next_namespace());
    let published = signal(if short {
        original[..1].to_vec()
    } else {
        original
    });
    let cache_revision = signal(1);
    let reading = ReadingState::new(element_ref());
    reading.set_follow(captured.clone(), following);
    let copy = signal_with(
        Rc::new(std::cell::RefCell::new(octarium_i18n::I18n::new(
            Default::default(),
        ))),
        SignalEquals::Never,
    );
    let context = TranscriptContext {
        active: None,
        source: computed(move || Some(transcript_source.clone())),
        rows: computed(move || published.get()),
        reading,
        paging: Some(HistoryPaging {
            status: computed(move || {
                let revision = cache_revision.get();
                Some(HistoryReadStatus {
                    load: HistoryLoad::Idle,
                    stale: false,
                    cache_revision: revision,
                    reader_revision: 1,
                    pages: u64::from(autofill && revision > 1),
                    has_newer: false,
                })
            }),
            has_earlier: computed(|| true),
            has_newer: computed(|| false),
            detached: computed(|| false),
            request_generation: computed(|| 1),
            request: Rc::new(move |generation, trigger, _direction| {
                assert_eq!(generation, 1);
                if autofill {
                    assert_eq!(trigger, HistoryTrigger::ViewportFill);
                } else {
                    assert_eq!(trigger, HistoryTrigger::Reader);
                }
                PAGING_REQUESTS.with(|requests| requests.set(requests.get() + 1));
                Ok(())
            }),
        }),
        message_navigation: navigation,
        inset: computed(|| 0.0),
        copy: copy.read_only(),
    };
    let pane = view().flex_col().w_full().h_full();
    let pane = if autofill {
        pane.child(transcript_with_handoff_autofill(
            captured,
            context,
            None,
            history_feedback,
        ))
    } else {
        pane.child(transcript(captured, context, history_feedback))
    };
    pane.child(
        view()
            .optional_label(Some("Append paging tail".into()))
            .on_press(move || {
                published.set(appended.clone());
            }),
    )
    .child(
        view()
            .optional_label(Some("Publish older page".into()))
            .on_press(move || {
                published.set(if short {
                    prepended[OLDER_ROWS - 1..OLDER_ROWS + 1].to_vec()
                } else {
                    prepended.clone()
                });
                cache_revision.set(2);
            }),
    )
}

#[test]
fn mounted_paging_survives_tail_append_while_measuring() {
    use nsh_core::element::Root;

    use crate::nsh::ui::shell::menu::tests::MenuHarness;
    let [original, appended, prepended] = paging_rows(rows::next_namespace());
    assert_eq!(original.len(), INITIAL_ROWS);
    assert_eq!(appended.len(), INITIAL_ROWS + 1);
    assert_eq!(prepended[OLDER_ROWS].id, original[0].id);
    assert_eq!(
        appended[..original.len()]
            .iter()
            .map(|row| row.id)
            .collect::<Vec<_>>(),
        original.iter().map(|row| row.id).collect::<Vec<_>>(),
        "appending a row must preserve the projected RowId prefix"
    );
    PAGING_REQUESTS.with(|requests| requests.set(0));
    let mut app = MenuHarness::new(&Root::new::<PagingReading>(|| ()), 900., 500.);
    assert_eq!(app.vertical_scrolls.len(), 1, "exactly one reading scroll");
    let scroll = *app.vertical_scrolls.iter().next().unwrap();
    assert!(app.core.component_event(
        scroll,
        nsh_core::EventKind::Scroll,
        &nsh_core::EventPayload::Scroll(point(px(0.), px(0.))),
    ));
    assert_eq!(PAGING_REQUESTS.with(Cell::get), 0);
    for _ in 0..2 {
        let event = WheelEvent::new(
            point(px(10.), px(10.)),
            point(px(10.), px(10.)),
            WheelDelta::Lines(point(0.0, -1.0)),
            Default::default(),
        );
        assert!(app.core.component_event(
            scroll,
            nsh_core::EventKind::Wheel,
            &nsh_core::EventPayload::Wheel(event),
        ));
    }
    app.core.run_component_tasks();
    assert_eq!(
        PAGING_REQUESTS.with(Cell::get),
        1,
        "overlapping upward wheels must dispatch exactly one immediate page request"
    );
    let append = app.labels["Append paging tail"];
    assert!(app.core.component_event(
        append,
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    ));
    app.settle();
    assert_eq!(
        PAGING_REQUESTS.with(Cell::get),
        1,
        "tail append must preserve the in-flight page request without duplicating it"
    );

    let retained_text = format!("Synthetic reading {OLDER_ROWS}");
    let text_y = |app: &MenuHarness| {
        let mut positions = app.texts.iter().filter_map(|(&node, text)| {
            (text == &retained_text)
                .then(|| app.core.measure(node))
                .flatten()
                .map(|measurement| measurement.page.y.0)
        });
        let y = positions.next().expect("mounted text of the retained row");
        assert!(positions.next().is_none(), "retained row rendered twice");
        y
    };
    let before_y = text_y(&app);
    let viewport = app.core.measure(scroll).expect("reading viewport");
    assert!(before_y >= viewport.page.y.0);
    assert!(before_y < viewport.page.y.0 + viewport.frame.size.height.0);
    assert!(app.core.component_event(
        app.labels["Publish older page"],
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    ));
    app.settle();
    let drift = text_y(&app) - before_y;
    assert!(
        drift.abs() < 1.,
        "prepend moved the retained row by {drift}pt"
    );
    assert_eq!(
        PAGING_REQUESTS.with(Cell::get),
        1,
        "prepend must not page again"
    );
}

#[test]
fn prefetch_arriving_after_reader_reaches_hard_top_keeps_first_row() {
    use nsh_core::{EventKind, EventPayload, element::Root};

    use crate::nsh::ui::shell::menu::tests::MenuHarness;
    PAGING_REQUESTS.with(|v| v.set(0));
    let mut app = MenuHarness::new(&Root::new::<PagingReading>(|| ()), 900., 500.);
    let scroll = *app.vertical_scrolls.iter().next().unwrap();
    let go = |app: &mut MenuHarness, y| {
        let point = point(px(0.), px(y));
        app.scroll_offsets.insert(scroll, point);
        app.core.set_scroll_offset(scroll, point, 0);
        assert!(
            app.core
                .component_event(scroll, EventKind::Scroll, &EventPayload::Scroll(point))
        );
        app.settle();
    };
    go(&mut app, 0.);
    go(&mut app, 300.);
    go(&mut app, 15.);
    let wheel = WheelEvent::new(
        point(px(10.), px(10.)),
        point(px(10.), px(10.)),
        WheelDelta::Lines(point(0., -1.)),
        Default::default(),
    );
    assert!(
        app.core
            .component_event(scroll, EventKind::Wheel, &EventPayload::Wheel(wheel))
    );
    app.settle();
    assert_eq!(
        PAGING_REQUESTS.with(Cell::get),
        1,
        "must prefetch before reaching zero"
    );
    go(&mut app, 0.);
    let label = format!("Synthetic reading {OLDER_ROWS}");
    let anchor_y = |app: &MenuHarness| {
        app.texts
            .iter()
            .find_map(|(node, value)| {
                (value == &label)
                    .then(|| app.core.measure(*node))
                    .flatten()
                    .map(|m| m.page.y.0)
            })
            .expect("first old row is mounted")
    };
    let before = anchor_y(&app);
    assert!(app.core.component_event(
        app.labels["Publish older page"],
        EventKind::Press,
        &EventPayload::None
    ));
    app.settle();
    let drift = anchor_y(&app) - before;
    assert!(drift.abs() <= 1., "hard-top anchor drifted by {drift}pt");
    assert_eq!(PAGING_REQUESTS.with(Cell::get), 1);
}

#[test]
fn top_inset_dead_zone_prepend_keeps_first_row_in_place() {
    use nsh_core::{EventKind, EventPayload, element::Root};

    use crate::nsh::ui::shell::menu::tests::MenuHarness;
    PAGING_REQUESTS.with(|v| v.set(0));
    let mut app = MenuHarness::new(&Root::new::<PagingReading>(|| ()), 900., 500.);
    let scroll = *app.vertical_scrolls.iter().next().unwrap();
    let go = |app: &mut MenuHarness, y| {
        let point = point(px(0.), px(y));
        app.scroll_offsets.insert(scroll, point);
        app.core.set_scroll_offset(scroll, point, 0);
        assert!(
            app.core
                .component_event(scroll, EventKind::Scroll, &EventPayload::Scroll(point))
        );
        app.settle();
    };
    go(&mut app, 0.);
    go(&mut app, 300.);
    // Stop at y = 10.0, inside the `space::LG` (16pt) top inset dead zone where
    // `ListState::offset <= 0.0` skips NSH's native splice compensation.
    go(&mut app, 10.);
    let wheel = WheelEvent::new(
        point(px(10.), px(10.)),
        point(px(10.), px(10.)),
        WheelDelta::Lines(point(0., -1.)),
        Default::default(),
    );
    assert!(
        app.core
            .component_event(scroll, EventKind::Wheel, &EventPayload::Wheel(wheel))
    );
    app.settle();
    assert_eq!(PAGING_REQUESTS.with(Cell::get), 1);

    let label = format!("Synthetic reading {OLDER_ROWS}");
    let anchor_y = |app: &MenuHarness| {
        app.texts
            .iter()
            .find_map(|(node, value)| {
                (value == &label)
                    .then(|| app.core.measure(*node))
                    .flatten()
                    .map(|m| m.page.y.0)
            })
            .expect("first old row must remain visible, not jump into newly loaded older rows")
    };
    let before = anchor_y(&app);
    assert!(app.core.component_event(
        app.labels["Publish older page"],
        EventKind::Press,
        &EventPayload::None
    ));
    app.settle();
    let drift = anchor_y(&app) - before;
    assert!(
        drift.abs() <= 1.,
        "dead-zone (y=10) prepend drifted anchor by {drift}pt"
    );
    assert_eq!(PAGING_REQUESTS.with(Cell::get), 1);
}

#[test]
fn negative_overscroll_rebound_at_top_still_keeps_first_row() {
    use nsh_core::{EventKind, EventPayload, element::Root};

    use crate::nsh::ui::shell::menu::tests::MenuHarness;
    PAGING_REQUESTS.with(|v| v.set(0));
    let mut app = MenuHarness::new(&Root::new::<PagingReading>(|| ()), 900., 500.);
    let scroll = *app.vertical_scrolls.iter().next().unwrap();
    let go = |app: &mut MenuHarness, y| {
        let point = point(px(0.), px(y));
        app.scroll_offsets.insert(scroll, point);
        app.core.set_scroll_offset(scroll, point, 0);
        assert!(
            app.core
                .component_event(scroll, EventKind::Scroll, &EventPayload::Scroll(point))
        );
        app.settle();
    };
    go(&mut app, 0.);
    go(&mut app, 300.);
    go(&mut app, 0.);
    let wheel = WheelEvent::new(
        point(px(10.), px(10.)),
        point(px(10.), px(10.)),
        WheelDelta::Lines(point(0., -1.)),
        Default::default(),
    );
    assert!(
        app.core
            .component_event(scroll, EventKind::Wheel, &EventPayload::Wheel(wheel))
    );
    app.settle();
    assert_eq!(PAGING_REQUESTS.with(Cell::get), 1);

    // Simulate macOS rubber-band overscroll and elastic rebound back to 0.0
    // while the page request is in flight.
    go(&mut app, -24.);
    go(&mut app, -8.);
    go(&mut app, 0.);

    let label = format!("Synthetic reading {OLDER_ROWS}");
    let anchor_y = |app: &MenuHarness| {
        app.texts
            .iter()
            .find_map(|(node, value)| {
                (value == &label)
                    .then(|| app.core.measure(*node))
                    .flatten()
                    .map(|m| m.page.y.0)
            })
            .expect("first old row must remain visible after rubber-band rebound")
    };
    let before = anchor_y(&app);
    assert!(app.core.component_event(
        app.labels["Publish older page"],
        EventKind::Press,
        &EventPayload::None
    ));
    app.settle();
    let drift = anchor_y(&app) - before;
    assert!(
        drift.abs() <= 1.,
        "overscroll rebound drifted hard-top anchor by {drift}pt"
    );
    assert_eq!(PAGING_REQUESTS.with(Cell::get), 1);
}

/// An offset-only `Scroll` payload reads as "at the tail" (zero content), so
/// reader-realistic gestures report the sizes the platform would.
fn report_scroll(
    app: &mut crate::nsh::ui::shell::menu::tests::MenuHarness,
    scroll: nsh_core::NodeId,
    y: f32,
) {
    use nsh_core::{EventKind, EventPayload, PayloadValue};
    let point = point(px(0.), px(y));
    app.scroll_offsets.insert(scroll, point);
    app.core.set_scroll_offset(scroll, point, 0);
    let (_, content, size, _) = app.core.scroll_listener(scroll).unwrap();
    let payload = EventPayload::Map(vec![
        ("offset", PayloadValue::Point(point)),
        ("contentSize", PayloadValue::Size(content)),
        ("size", PayloadValue::Size(size)),
    ]);
    assert!(
        app.core
            .component_event(scroll, EventKind::Scroll, &payload)
    );
    app.settle();
}

#[test]
fn top_arrival_keeps_position_whatever_the_reader_does_while_loading() {
    use nsh_core::{EventKind, EventPayload, element::Root};

    use crate::nsh::ui::shell::menu::tests::MenuHarness;
    // (offset the reader parks at when the request fires, offsets visited
    // while the page is in flight)
    let cases: [(f32, &[f32]); 7] = [
        (0., &[]),
        (10., &[]),
        (0., &[6.]),
        (0., &[3., 9., 14.]),
        (0., &[-24., -8., 0.]),
        (10., &[0., 5.]),
        (0., &[40., 4.]),
    ];
    for (park, wander) in cases {
        PAGING_REQUESTS.with(|v| v.set(0));
        let mut app = MenuHarness::new(&Root::new::<PagingReading>(|| ()), 900., 500.);
        let scroll = *app.vertical_scrolls.iter().next().unwrap();
        report_scroll(&mut app, scroll, 0.);
        report_scroll(&mut app, scroll, 300.);
        report_scroll(&mut app, scroll, park);
        let wheel = WheelEvent::new(
            point(px(10.), px(10.)),
            point(px(10.), px(10.)),
            WheelDelta::Lines(point(0., -1.)),
            Default::default(),
        );
        assert!(
            app.core
                .component_event(scroll, EventKind::Wheel, &EventPayload::Wheel(wheel))
        );
        app.settle();
        assert_eq!(PAGING_REQUESTS.with(Cell::get), 1, "case {park} {wander:?}");
        for y in wander {
            report_scroll(&mut app, scroll, *y);
        }
        let label = format!("Synthetic reading {OLDER_ROWS}");
        let anchor_y = |app: &MenuHarness| {
            app.texts
                .iter()
                .find_map(|(node, value)| {
                    (value == &label)
                        .then(|| app.core.measure(*node))
                        .flatten()
                        .map(|m| m.page.y.0)
                })
                .expect("first old row is mounted")
        };
        let before = anchor_y(&app);
        assert!(app.core.component_event(
            app.labels["Publish older page"],
            EventKind::Press,
            &EventPayload::None
        ));
        app.settle();
        let drift = anchor_y(&app) - before;
        assert!(
            drift.abs() <= 1.,
            "case park={park} wander={wander:?}: anchor drifted by {drift}pt"
        );
    }
}

#[test]
fn short_following_transcript_fills_without_repeating_on_publication() {
    use nsh_core::element::Root;

    use crate::nsh::ui::shell::menu::tests::MenuHarness;

    PAGING_REQUESTS.with(|requests| requests.set(0));
    let mut app = MenuHarness::new(&Root::new::<AutofillReading>(|| ()), 900., 700.);
    app.settle();
    assert_eq!(PAGING_REQUESTS.with(Cell::get), 1);

    for label in ["Publish older page", "Append paging tail"] {
        assert!(app.core.component_event(
            app.labels[label],
            nsh_core::EventKind::Press,
            &nsh_core::EventPayload::None,
        ));
        app.settle();
        assert_eq!(PAGING_REQUESTS.with(Cell::get), 1, "after {label}");
    }
}

#[test]
fn short_transcript_loads_once_per_upward_wheel_burst() {
    use nsh_core::element::Root;

    use crate::nsh::ui::shell::menu::tests::MenuHarness;
    PAGING_REQUESTS.with(|requests| requests.set(0));
    let mut app = MenuHarness::new(&Root::new::<ShortPagingReading>(|| ()), 900., 700.);
    let scroll = *app.vertical_scrolls.iter().next().unwrap();
    assert!(app.core.component_event(
        scroll,
        nsh_core::EventKind::Scroll,
        &nsh_core::EventPayload::Scroll(point(px(0.), px(0.))),
    ));
    let wheel = |app: &mut MenuHarness| {
        let event = WheelEvent::new(
            point(px(10.), px(10.)),
            point(px(10.), px(10.)),
            WheelDelta::Lines(point(0.0, -1.0)),
            Default::default(),
        );
        assert!(app.core.component_event(
            scroll,
            nsh_core::EventKind::Wheel,
            &nsh_core::EventPayload::Wheel(event),
        ));
        app.settle();
    };
    wheel(&mut app);
    assert_eq!(PAGING_REQUESTS.with(Cell::get), 1);
    assert!(app.core.component_event(
        app.labels["Publish older page"],
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    ));
    app.settle();
    wheel(&mut app);
    assert_eq!(
        PAGING_REQUESTS.with(Cell::get),
        1,
        "same burst drained another page"
    );

    std::thread::sleep(std::time::Duration::from_millis(300));
    wheel(&mut app);
    assert_eq!(
        PAGING_REQUESTS.with(Cell::get),
        2,
        "a fresh upward gesture must work at offset zero"
    );
}

#[test]
fn scrolling_to_bottom_resumes_follow_once_without_requesting_history() {
    use nsh_core::element::Root;

    use crate::nsh::ui::shell::menu::tests::MenuHarness;

    RESUME_COUNT.with(|count| count.set(0));
    PAGING_REQUESTS.with(|count| count.set(0));
    let mut app = MenuHarness::new(&Root::new::<ScrollToTailReading>(|| ()), 900., 500.);
    let scroll = *app.vertical_scrolls.iter().next().unwrap();
    let (_, content, viewport, _) = app.core.scroll_listener(scroll).unwrap();
    let bottom = content.height.0 - viewport.height.0;
    assert!(bottom > 100.);
    report_scroll(&mut app, scroll, 0.);
    report_scroll(&mut app, scroll, bottom - 16.);
    assert_eq!(RESUME_COUNT.with(Cell::get), 0);
    report_scroll(&mut app, scroll, bottom);
    report_scroll(&mut app, scroll, bottom);
    assert_eq!(RESUME_COUNT.with(Cell::get), 1);
    assert_eq!(PAGING_REQUESTS.with(Cell::get), 0);
}

#[test]
fn bottom_gesture_keeps_the_measured_transcript_extent() {
    use nsh_core::element::Root;

    use crate::nsh::ui::shell::menu::tests::MenuHarness;

    RESUME_COUNT.with(|count| count.set(0));
    PAGING_REQUESTS.with(|count| count.set(0));
    let mut app = MenuHarness::new(&Root::new::<ScrollToTailReading>(|| ()), 900., 500.);
    let scroll = *app.vertical_scrolls.iter().next().unwrap();
    let geometry = |app: &MenuHarness| {
        let (_, content, viewport, _) = app.core.scroll_listener(scroll).unwrap();
        (content.height.0, viewport.height.0)
    };
    // Warm the last cells so this measures touch-bottom behavior, not the
    // normal substitution of newly visible cells' estimates with measurements.
    let (content, viewport) = geometry(&app);
    report_scroll(&mut app, scroll, content - viewport - 40.);
    let before = geometry(&app);
    report_scroll(&mut app, scroll, before.0 - before.1 - 16.);
    assert_eq!(geometry(&app), before);

    app.enable_scroll_physics(scroll);
    app.begin_trackpad_scroll(scroll);
    app.move_trackpad_scroll(scroll, 16.);
    assert_eq!(geometry(&app), before, "at bottom");
    app.move_trackpad_scroll(scroll, 120.);
    assert_eq!(geometry(&app), before, "while scrolling past the bottom");
    app.end_trackpad_scroll(scroll, 0.);
    for _ in 0..64 {
        app.advance_scroll_frame(scroll);
        assert_eq!(geometry(&app), before, "after releasing the gesture");
    }
    assert!((app.scroll_offsets[&scroll].y.0 - (before.0 - before.1)).abs() < 1.);
    assert_eq!(PAGING_REQUESTS.with(Cell::get), 0);
}

#[test]
fn tail_follow_survives_resize_and_append_but_not_reading_upward() {
    use nsh_core::{EventKind, EventPayload, element::Root};

    use crate::nsh::ui::shell::menu::tests::MenuHarness;
    let mut app = MenuHarness::new(&Root::new::<FollowingReading>(|| ()), 900., 500.);
    let scroll = *app.vertical_scrolls.iter().next().unwrap();
    let offset = |app: &MenuHarness| app.scroll_offsets.get(&scroll).map_or(0., |p| p.y.0);
    let end = |app: &MenuHarness| {
        let (_, content, viewport, _) = app.core.scroll_listener(scroll).unwrap();
        (content.height.0 - viewport.height.0).max(0.0)
    };
    let user_scroll = |app: &mut MenuHarness, y| {
        let point = point(px(0.), px(y));
        app.scroll_offsets.insert(scroll, point);
        app.core.set_scroll_offset(scroll, point, 0);
        assert!(
            app.core
                .component_event(scroll, EventKind::Scroll, &EventPayload::Scroll(point))
        );
    };
    let append = |app: &mut MenuHarness| {
        assert!(app.core.component_event(
            app.labels["Append paging tail"],
            EventKind::Press,
            &EventPayload::None
        ));
        app.settle();
    };

    assert!(end(&app) > 400.);
    assert!((end(&app) - offset(&app)).abs() < 1.);
    app.core
        .set_viewport(nsh_core::Size::new(px(900.), px(700.)));
    app.settle();
    let before_append = end(&app);
    user_scroll(&mut app, before_append);
    append(&mut app);
    assert!(end(&app) > before_append);
    assert!((end(&app) - offset(&app)).abs() < 1.);

    let away = end(&app) - 180.;
    let wheel = WheelEvent::new(
        point(px(10.), px(10.)),
        point(px(10.), px(10.)),
        WheelDelta::Lines(point(0., -1.)),
        Default::default(),
    );
    assert!(
        app.core
            .component_event(scroll, EventKind::Wheel, &EventPayload::Wheel(wheel))
    );
    user_scroll(&mut app, away);
    assert!(app.core.component_event(
        app.labels["Publish older page"],
        EventKind::Press,
        &EventPayload::None
    ));
    app.settle();
    assert!(
        end(&app) - offset(&app) > 100.,
        "new layout pulled a history reader to the tail"
    );
}

thread_local! {
    static PAUSE_COUNT: Cell<usize> = const { Cell::new(0) };
}

#[component]
fn ObservedFollowingReading() -> impl IntoElement {
    use octarium_ui_message::navigation::Navigation;

    let navigation = MessageNavigation::new(computed(|| None), computed(|| None), |action| {
        if matches!(action, Navigation::Follow(false)) {
            PAUSE_COUNT.with(|count| count.set(count.get() + 1));
        }
    });
    paging_fixture(false, true, false, Some(navigation))
}

#[test]
fn tail_follow_recovers_when_first_reply_interrupts_landing() {
    // The stale target can be past a short reply's end or short of a long
    // reply's end. The two corrections come without any reader input.
    for reply_growth in [160.5, 610.5] {
        assert_follow_after_first_reply(reply_growth, false);
    }
}

#[test]
fn dragging_during_tail_landing_can_pause_follow() {
    assert_follow_after_first_reply(160.5, true);
}

fn assert_follow_after_first_reply(reply_growth: f32, drag: bool) {
    use nsh_core::{EventKind, EventPayload, PayloadValue, element::Root};

    use crate::nsh::ui::shell::menu::tests::MenuHarness;

    PAUSE_COUNT.with(|count| count.set(0));
    let mut app = MenuHarness::new(&Root::new::<ObservedFollowingReading>(|| ()), 900., 500.);
    let scroll = *app.vertical_scrolls.iter().next().unwrap();
    let (_, content, viewport, _) = app.core.scroll_listener(scroll).unwrap();
    let end = content.height.0 - viewport.height.0;
    let reply_content = Size::new(content.width, px(content.height.0 + reply_growth));
    for (report, y) in [end + 390., end + 122.5, end + 19.].into_iter().enumerate() {
        let offset = point(px(0.), px(y));
        if drag && report == 1 {
            assert!(app.core.component_event(
                scroll,
                EventKind::ScrollDragStart,
                &EventPayload::Scroll(app.scroll_offsets[&scroll]),
            ));
        }
        app.scroll_offsets.insert(scroll, offset);
        app.core.set_scroll_offset(scroll, offset, 0);
        let payload = EventPayload::Map(vec![
            ("offset", PayloadValue::Point(offset)),
            ("contentSize", PayloadValue::Size(reply_content)),
            ("size", PayloadValue::Size(viewport)),
        ]);
        assert!(
            app.core
                .component_event(scroll, EventKind::Scroll, &payload)
        );
    }
    assert_eq!(PAUSE_COUNT.with(Cell::get), usize::from(drag));
    app.settle();
    if drag {
        return;
    }
    let before_append = app.scroll_offsets[&scroll].y.0;
    assert!(app.core.component_event(
        app.labels["Append paging tail"],
        EventKind::Press,
        &EventPayload::None,
    ));
    app.settle();
    let (_, content, viewport, _) = app.core.scroll_listener(scroll).unwrap();
    let end = content.height.0 - viewport.height.0;
    assert!(end > before_append + 4.);
    let remaining = end - app.scroll_offsets[&scroll].y.0;
    assert!(
        remaining.abs() <= 4.,
        "first reply lost tail follow, remaining {remaining}pt"
    );
}

#[component]
fn SlidingNewerReading() -> impl IntoElement {
    let captured = source("sliding-newer");
    let transcript_source = captured.clone();
    let complete = projected_with_roles(
        rows::next_namespace(),
        [MessageRole::User, MessageRole::Assistant]
            .into_iter()
            .cycle()
            .take(36),
    );
    // The detached projection contains only the older contiguous range.
    let initial = complete[0..20].to_vec();
    // Sliding newer evicts 0..7 and supplies the bridge to the live tail.
    let slid = complete[7..36].to_vec();

    let published = signal(initial);
    let cache_revision = signal(1_u64);
    let has_newer = signal(true);
    let detached = signal(true);
    let reading = ReadingState::new(element_ref());
    reading.set_follow(captured.clone(), false);
    let copy = signal_with(
        Rc::new(std::cell::RefCell::new(octarium_i18n::I18n::new(
            Default::default(),
        ))),
        SignalEquals::Never,
    );
    view()
        .flex_col()
        .w_full()
        .h_full()
        .child(transcript(
            captured,
            TranscriptContext {
                active: None,
                source: computed(move || Some(transcript_source.clone())),
                rows: computed(move || published.get()),
                reading,
                paging: Some(HistoryPaging {
                    status: computed(move || {
                        let revision = cache_revision.get();
                        Some(HistoryReadStatus {
                            load: HistoryLoad::Idle,
                            stale: false,
                            cache_revision: revision,
                            reader_revision: 1,
                            pages: 0,
                            has_newer: has_newer.get(),
                        })
                    }),
                    has_earlier: computed(|| true),
                    has_newer: computed(move || has_newer.get()),
                    detached: computed(move || detached.get()),
                    request_generation: computed(|| 1),
                    request: Rc::new(|_, _, direction| {
                        match direction {
                            HistoryDirection::Newer => NEWER_REQUESTS.with(|v| v.set(v.get() + 1)),
                            HistoryDirection::Earlier => {
                                PAGING_REQUESTS.with(|v| v.set(v.get() + 1))
                            }
                        }
                        Ok(())
                    }),
                }),
                message_navigation: None,
                inset: computed(|| 0.0),
                copy: copy.read_only(),
            },
            history_feedback,
        ))
        .child(
            view()
                .optional_label(Some("Publish newer slide".into()))
                .on_press(move || {
                    // The revision lands last: the pager treats "no newer
                    // history" at the old revision as a cancelled demand.
                    published.set(slid.clone());
                    detached.set(false);
                    cache_revision.set(2);
                    has_newer.set(false);
                }),
        )
}

#[test]
fn tab_switch_at_top_keeps_pre_fetch_row_across_large_prepend() {
    use nsh_core::{EventKind, EventPayload, element::Root};
    use octarium_ui_message::navigation::{Navigation, NavigationView, ViewportAnchor};

    use crate::nsh::ui::shell::menu::tests::MenuHarness;

    #[component]
    fn TabSwitchAtTopFixture() -> impl IntoElement {
        let captured = source("tab-switch-top");
        let transcript_source = captured.clone();
        let complete = projected_with_roles(
            rows::next_namespace(),
            [MessageRole::User, MessageRole::Assistant]
                .into_iter()
                .cycle()
                .take(80),
        );
        let initial = complete[60..80].to_vec();
        let published = signal(initial.clone());
        let cache_revision = signal(0_u64);
        let active = signal(true);
        let visible = signal(true);
        let nav_state = signal(Some(NavigationView {
            following: false,
            anchor: Some(ViewportAnchor {
                row: initial[0].id,
                intra: -16.0,
            }),
            latest_revision: 0,
        }));
        let reading = ReadingState::new(element_ref());
        let copy = signal_with(
            Rc::new(std::cell::RefCell::new(octarium_i18n::I18n::new(
                Default::default(),
            ))),
            SignalEquals::Never,
        );
        let nav = MessageNavigation::new(
            computed(move || nav_state.get()),
            computed(|| None),
            move |action| {
                if let Navigation::Follow(f) = action {
                    nav_state.update(|s| {
                        if let Some(s) = s {
                            s.following = f;
                        }
                    });
                }
            },
        );
        view()
            .flex_col()
            .w_full()
            .h_full()
            .child(
                view()
                    .style_when(move || !visible.get(), |s| s.hidden())
                    .flex_1()
                    .min_h(px(0.0))
                    .child(transcript(
                        captured,
                        TranscriptContext {
                            active: Some(computed(move || active.get())),
                            source: computed(move || Some(transcript_source.clone())),
                            rows: computed(move || published.get()),
                            reading,
                            paging: Some(HistoryPaging {
                                status: computed(move || {
                                    Some(HistoryReadStatus {
                                        load: HistoryLoad::Idle,
                                        stale: false,
                                        cache_revision: cache_revision.get(),
                                        reader_revision: 1,
                                        pages: 0,
                                        has_newer: false,
                                    })
                                }),
                                has_earlier: computed(|| true),
                                has_newer: computed(|| false),
                                detached: computed(|| false),
                                request_generation: computed(|| 1),
                                request: Rc::new(|_, _, _| {
                                    PAGING_REQUESTS.with(|r| r.set(r.get() + 1));
                                    Ok(())
                                }),
                            }),
                            message_navigation: Some(nav),
                            inset: computed(|| 0.0),
                            copy: copy.read_only(),
                        },
                        history_feedback,
                    )),
            )
            .child(
                view()
                    .optional_label(Some("Park tab".into()))
                    .on_press(move || {
                        visible.set(false);
                        active.set(false);
                    }),
            )
            .child(
                view()
                    .optional_label(Some("Reveal tab".into()))
                    .on_press(move || {
                        visible.set(true);
                        active.set(true);
                    }),
            )
            .child(
                view()
                    .optional_label(Some("Publish older".into()))
                    .on_press(move || {
                        published.set(complete.clone());
                        cache_revision.set(1);
                    }),
            )
    }

    PAGING_REQUESTS.with(|v| v.set(0));
    let mut app = MenuHarness::new(&Root::new::<TabSwitchAtTopFixture>(|| ()), 900., 500.);
    let scroll = *app.vertical_scrolls.iter().next().unwrap();
    assert!(app.core.component_event(
        app.labels["Park tab"],
        EventKind::Press,
        &EventPayload::None
    ));
    app.settle();
    assert!(app.core.component_event(
        app.labels["Reveal tab"],
        EventKind::Press,
        &EventPayload::None
    ));
    app.settle();

    let row_y = |app: &MenuHarness| {
        app.texts.iter().find_map(|(node, text)| {
            (text == "Synthetic reading 60")
                .then(|| app.core.measure(*node))
                .flatten()
                .map(|m| m.page.y.0)
        })
    };
    let before = row_y(&app).expect("pre-fetch top row visible after tab switch");
    let wheel = WheelEvent::new(
        point(px(10.), px(10.)),
        point(px(10.), px(10.)),
        WheelDelta::Lines(point(0., -1.)),
        Default::default(),
    );
    assert!(
        app.core
            .component_event(scroll, EventKind::Wheel, &EventPayload::Wheel(wheel))
    );
    app.settle();
    assert_eq!(PAGING_REQUESTS.with(Cell::get), 1);

    assert!(app.core.component_event(
        app.labels["Publish older"],
        EventKind::Press,
        &EventPayload::None
    ));
    app.settle();
    let after = row_y(&app).expect("pre-fetch top row remains visible after large prepend");
    let drift = after - before;
    assert!(
        drift.abs() <= 1.,
        "tab-switch top prepend drifted anchor by {drift}pt (before={before}, after={after})"
    );
}

#[test]
fn tab_switch_without_a_resolvable_anchor_follows_the_latest_rows() {
    use nsh_core::{EventKind, EventPayload, element::Root};
    use octarium_ui_message::navigation::{Navigation, NavigationView};

    use crate::nsh::ui::shell::menu::tests::MenuHarness;

    #[component]
    fn TopWithoutAnchorTab() -> impl IntoElement {
        tab_with_unrestorable_anchor(false)
    }

    #[component]
    fn TopWithMissingAnchorTab() -> impl IntoElement {
        tab_with_unrestorable_anchor(true)
    }

    fn tab_with_unrestorable_anchor(missing_anchor: bool) -> impl IntoElement {
        let captured = source("top-without-anchor");
        let transcript_source = captured.clone();
        let complete = projected_with_roles(
            rows::next_namespace(),
            [MessageRole::User, MessageRole::Assistant]
                .into_iter()
                .cycle()
                .take(80),
        );
        let initial = complete[60..80].to_vec();
        let anchor = missing_anchor.then_some(octarium_ui_message::navigation::ViewportAnchor {
            row: complete[0].id,
            intra: 0.0,
        });
        let published = signal(initial);
        let cache_revision = signal(0_u64);
        let nav_state = signal(Some(NavigationView {
            following: false,
            anchor,
            latest_revision: 0,
        }));
        let reading = ReadingState::new(element_ref());
        let copy = signal_with(
            Rc::new(std::cell::RefCell::new(octarium_i18n::I18n::new(
                Default::default(),
            ))),
            SignalEquals::Never,
        );
        let nav = MessageNavigation::new(
            computed(move || nav_state.get()),
            computed(|| None),
            move |action| {
                if let Navigation::Follow(f) = action {
                    nav_state.update(|s| {
                        if let Some(s) = s {
                            s.following = f;
                        }
                    });
                }
            },
        );
        view()
            .flex_col()
            .w_full()
            .h_full()
            .child(transcript(
                captured,
                TranscriptContext {
                    active: None,
                    source: computed(move || Some(transcript_source.clone())),
                    rows: computed(move || published.get()),
                    reading,
                    paging: Some(HistoryPaging {
                        status: computed(move || {
                            Some(HistoryReadStatus {
                                load: HistoryLoad::Idle,
                                stale: false,
                                cache_revision: cache_revision.get(),
                                reader_revision: 1,
                                pages: 0,
                                has_newer: false,
                            })
                        }),
                        has_earlier: computed(|| true),
                        has_newer: computed(|| false),
                        detached: computed(|| false),
                        request_generation: computed(|| 1),
                        request: Rc::new(|_, _, _| {
                            PAGING_REQUESTS.with(|r| r.set(r.get() + 1));
                            Ok(())
                        }),
                    }),
                    message_navigation: Some(nav),
                    inset: computed(|| 0.0),
                    copy: copy.read_only(),
                },
                history_feedback,
            ))
            .child(
                view()
                    .optional_label(Some("Publish older".into()))
                    .on_press(move || {
                        published.set(complete.clone());
                        cache_revision.set(1);
                    }),
            )
    }

    for (root, missing_anchor) in [
        (Root::new::<TopWithoutAnchorTab>(|| ()), false),
        (Root::new::<TopWithMissingAnchorTab>(|| ()), true),
    ] {
        let mut app = MenuHarness::new(&root, 900., 500.);
        let scroll = *app.vertical_scrolls.iter().next().unwrap();
        let assert_latest = |app: &MenuHarness, stage: &str| {
            let (_, content, viewport, _) = app.core.scroll_listener(scroll).unwrap();
            let end = content.height.0 - viewport.height.0;
            let offset = app.scroll_offsets.get(&scroll).map_or(0., |p| p.y.0);
            assert!(end > 0.);
            assert!(
                (end - offset).abs() < 1.,
                "{stage}: unrestorable anchor (missing row: {missing_anchor}) left offset {offset}, expected {end}"
            );
        };
        assert_latest(&app, "mount");
        assert!(app.core.component_event(
            app.labels["Publish older"],
            EventKind::Press,
            &EventPayload::None
        ));
        app.settle();
        assert_latest(&app, "after prepend");
    }
}

#[test]
fn downward_scroll_near_detached_edge_requests_newer_page_and_keeps_position() {
    use nsh_core::{EventKind, EventPayload, element::Root};

    use crate::nsh::ui::shell::menu::tests::MenuHarness;
    PAGING_REQUESTS.with(|v| v.set(0));
    NEWER_REQUESTS.with(|v| v.set(0));
    let mut app = MenuHarness::new(&Root::new::<SlidingNewerReading>(|| ()), 900., 500.);
    let scroll = *app.vertical_scrolls.iter().next().unwrap();
    let initial_nums: Vec<_> = app
        .texts
        .values()
        .filter_map(|t| t.strip_prefix("Synthetic reading "))
        .collect();
    assert!(
        initial_nums.contains(&"2"),
        "initial mounted texts missing row 2: offset={:?}, nums={initial_nums:?}",
        app.scroll_offsets.get(&scroll)
    );
    let go = |app: &mut MenuHarness, y| {
        use nsh_core::PayloadValue;
        let point = point(px(0.), px(y));
        app.scroll_offsets.insert(scroll, point);
        app.core.set_scroll_offset(scroll, point, 0);
        // A full report: the pager derives distance-to-tail from the sizes, so
        // an offset-only payload would read as "at the tail" and re-pin follow.
        let (_, content, size, _) = app.core.scroll_listener(scroll).unwrap();
        let payload = EventPayload::Map(vec![
            ("offset", PayloadValue::Point(point)),
            ("contentSize", PayloadValue::Size(content)),
            ("size", PayloadValue::Size(size)),
        ]);
        assert!(
            app.core
                .component_event(scroll, EventKind::Scroll, &payload)
        );
        app.settle();
    };
    go(&mut app, 0.);
    // Scroll downward incrementally until approaching the detached edge triggers newer-page prefetch.
    let mut y = 0.;
    while NEWER_REQUESTS.with(Cell::get) == 0 && y < 2000. {
        y += 80.;
        go(&mut app, y);
    }
    assert_eq!(
        NEWER_REQUESTS.with(Cell::get),
        1,
        "approaching the detached edge downward must request newer history"
    );
    assert_eq!(
        PAGING_REQUESTS.with(Cell::get),
        0,
        "downward sliding must not trigger older requests"
    );

    // Find a currently visible kept row near the detached edge and verify evicting older
    // rows from the top keeps that visible row steady on screen.
    let viewport_rect = app.core.measure(scroll).expect("viewport");
    let visible_kept = app
        .texts
        .iter()
        .filter_map(|(node, text)| {
            let num: usize = text.strip_prefix("Synthetic reading ")?.parse().ok()?;
            Some((
                num,
                text.clone(),
                app.core.measure(*node).map(|m| m.page.y.0),
            ))
        })
        .collect::<Vec<_>>();
    let (kept_label, before_y) = visible_kept
        .iter()
        .find_map(|(num, text, py)| {
            let py = (*py)?;
            ((7..20).contains(num)
                && py >= viewport_rect.page.y.0
                && py < viewport_rect.page.y.0 + viewport_rect.frame.size.height.0)
                .then(|| (text.clone(), py))
        })
        .unwrap_or_else(|| {
            let sample: Vec<_> = app
                .texts
                .values()
                .filter(|t| !t.is_empty())
                .take(30)
                .cloned()
                .collect();
            panic!(
                "a kept row near the detached edge must be visible (y={y}, vp={:?}, all_texts={}, non_empty={sample:?}, texts={visible_kept:?})",
                viewport_rect.page.y.0..viewport_rect.page.y.0 + viewport_rect.frame.size.height.0,
                app.texts.len()
            )
        });

    assert!(app.core.component_event(
        app.labels["Publish newer slide"],
        EventKind::Press,
        &EventPayload::None
    ));
    app.settle();
    let after_y = app
        .texts
        .iter()
        .find_map(|(node, text)| {
            (text == &kept_label)
                .then(|| app.core.measure(*node))
                .flatten()
                .map(|m| m.page.y.0)
        })
        .expect("kept row remains mounted after downward slide");
    let drift = after_y - before_y;
    assert!(
        drift.abs() <= 1.,
        "downward slide (evicting top older rows) drifted visible row by {drift}pt"
    );
    assert_eq!(PAGING_REQUESTS.with(Cell::get), 0);
    assert_eq!(NEWER_REQUESTS.with(Cell::get), 1);
}

#[test]
fn fast_upward_flick_arriving_mid_rubber_band_keeps_first_row_at_top() {
    use nsh_core::{EventKind, EventPayload, element::Root};

    use crate::nsh::ui::shell::menu::tests::MenuHarness;
    PAGING_REQUESTS.with(|v| v.set(0));
    let mut app = MenuHarness::new(&Root::new::<PagingReading>(|| ()), 900., 500.);
    let scroll = *app.vertical_scrolls.iter().next().unwrap();
    report_scroll(&mut app, scroll, 900.);
    // Simulate a rapid upward flick crossing the prefetch threshold and hitting
    // macOS negative rubber-band overscroll before the page arrives.
    report_scroll(&mut app, scroll, 420.);
    report_scroll(&mut app, scroll, 120.);
    report_scroll(&mut app, scroll, 0.);
    report_scroll(&mut app, scroll, -24.);
    assert_eq!(
        PAGING_REQUESTS.with(Cell::get),
        1,
        "fast upward flick must trigger exactly one immediate older-page request"
    );

    let viewport = app.core.measure(scroll).expect("viewport");
    let label = format!("Synthetic reading {OLDER_ROWS}");
    assert!(app.core.component_event(
        app.labels["Publish older page"],
        EventKind::Press,
        &EventPayload::None
    ));
    app.settle();
    let after_y = app
        .texts
        .iter()
        .find_map(|(node, value)| {
            (value == &label)
                .then(|| app.core.measure(*node))
                .flatten()
                .map(|m| m.page.y.0)
        })
        .expect("old first row must remain visible after mid-overscroll arrival");
    // Old row 0 rests cleanly at the top edge (`viewport.top + space::LG`),
    // never yanked upward off screen when the newly prepended row above measures.
    assert!(
        after_y >= viewport.page.y.0 && after_y <= viewport.page.y.0 + 40.,
        "mid-rubber-band arrival displaced old first row to y={after_y} (viewport top={})",
        viewport.page.y.0
    );
    assert_eq!(PAGING_REQUESTS.with(Cell::get), 1);
}

#[test]
fn following_tab_keeps_latest_message_when_older_history_prepends() {
    use nsh_core::{EventKind, EventPayload, element::Root};

    use crate::nsh::ui::shell::menu::tests::MenuHarness;
    let mut app = MenuHarness::new(&Root::new::<FollowingReading>(|| ()), 900., 500.);
    let scroll = *app.vertical_scrolls.iter().next().unwrap();
    let offset = |app: &MenuHarness| app.scroll_offsets.get(&scroll).map_or(0., |p| p.y.0);
    let end = |app: &MenuHarness| {
        let (_, content, viewport, _) = app.core.scroll_listener(scroll).unwrap();
        (content.height.0 - viewport.height.0).max(0.0)
    };
    assert!((end(&app) - offset(&app)).abs() < 1.);

    // Prepending older saved history while following must keep the latest row
    // pinned at the bottom instead of jumping to the newly prepended top.
    assert!(app.core.component_event(
        app.labels["Publish older page"],
        EventKind::Press,
        &EventPayload::None
    ));
    app.settle();
    assert!(
        (end(&app) - offset(&app)).abs() < 1.,
        "prepend while following moved away from latest: offset={} end={}",
        offset(&app),
        end(&app)
    );
}

#[test]
fn untracked_prepend_after_hitting_top_and_overscroll_keeps_global_position() {
    use nsh_core::{EventKind, EventPayload, element::Root};

    use crate::nsh::ui::shell::menu::tests::MenuHarness;
    // Test both hard-top (0.0) and negative rubber-band (-24.0) arrivals when
    // no tracked `prepend` was initiated (e.g. prefetch didn't fire before
    // hitting top, or older rows arrived from a background reload/retry).
    for arrival_y in [0.0_f32, -24.0] {
        PAGING_REQUESTS.with(|v| v.set(0));
        let mut app = MenuHarness::new(&Root::new::<PagingReading>(|| ()), 900., 500.);
        let scroll = *app.vertical_scrolls.iter().next().unwrap();
        report_scroll(&mut app, scroll, arrival_y);
        assert_eq!(
            PAGING_REQUESTS.with(Cell::get),
            0,
            "this test exercises an untracked prepend without an active prefetch"
        );
        let viewport = app.core.measure(scroll).expect("viewport");
        let label = format!("Synthetic reading {OLDER_ROWS}");
        assert!(app.core.component_event(
            app.labels["Publish older page"],
            EventKind::Press,
            &EventPayload::None
        ));
        app.settle();
        let after_y = app
            .texts
            .iter()
            .find_map(|(node, value)| {
                (value == &label)
                    .then(|| app.core.measure(*node))
                    .flatten()
                    .map(|m| m.page.y.0)
            })
            .expect("pre-prepend top row must remain visible");
        assert!(
            after_y >= viewport.page.y.0 && after_y <= viewport.page.y.0 + 40.,
            "untracked prepend at arrival_y={arrival_y} displaced top row to y={after_y} (viewport top={})",
            viewport.page.y.0
        );
    }
}

#[test]
fn continuous_upward_scroll_across_pages_rearms_prefetch_and_keeps_top_position() {
    use nsh_core::{EventKind, EventPayload, element::Root};

    use crate::nsh::ui::shell::menu::tests::MenuHarness;
    #[component]
    fn TwoPageReading() -> impl IntoElement {
        let captured = source("two-page");
        let transcript_source = captured.clone();
        let complete = projected_with_roles(
            rows::next_namespace(),
            [MessageRole::User, MessageRole::Assistant]
                .into_iter()
                .cycle()
                .take(32),
        );
        let page0 = complete[20..32].to_vec();
        let page1 = complete[10..32].to_vec();
        let page2 = complete;
        let published = signal(page0);
        let cache_revision = signal(1_u64);
        let reading = ReadingState::new(element_ref());
        reading.set_follow(captured.clone(), false);
        let copy = signal_with(
            Rc::new(std::cell::RefCell::new(octarium_i18n::I18n::new(
                Default::default(),
            ))),
            SignalEquals::Never,
        );
        view()
            .flex_col()
            .w_full()
            .h_full()
            .child(transcript(
                captured,
                TranscriptContext {
                    active: None,
                    source: computed(move || Some(transcript_source.clone())),
                    rows: computed(move || published.get()),
                    reading,
                    paging: Some(HistoryPaging {
                        status: computed(move || {
                            Some(HistoryReadStatus {
                                load: HistoryLoad::Idle,
                                stale: false,
                                cache_revision: cache_revision.get(),
                                reader_revision: 1,
                                pages: 0,
                                has_newer: false,
                            })
                        }),
                        has_earlier: computed(move || cache_revision.get() < 3),
                        has_newer: computed(|| false),
                        detached: computed(|| false),
                        request_generation: computed(|| 1),
                        request: Rc::new(|_, _, _| {
                            PAGING_REQUESTS.with(|r| r.set(r.get() + 1));
                            Ok(())
                        }),
                    }),
                    message_navigation: None,
                    inset: computed(|| 0.0),
                    copy: copy.read_only(),
                },
                history_feedback,
            ))
            .child(
                view()
                    .optional_label(Some("Publish page 1".into()))
                    .on_press(move || {
                        published.set(page1.clone());
                        cache_revision.set(2);
                    }),
            )
            .child(
                view()
                    .optional_label(Some("Publish page 2".into()))
                    .on_press(move || {
                        published.set(page2.clone());
                        cache_revision.set(3);
                    }),
            )
    }

    PAGING_REQUESTS.with(|v| v.set(0));
    let mut app = MenuHarness::new(&Root::new::<TwoPageReading>(|| ()), 900., 500.);
    let scroll = *app.vertical_scrolls.iter().next().unwrap();
    report_scroll(&mut app, scroll, 600.);
    // Prefetch fires while scrolling up, then scroll reaches hard top BEFORE
    // page 1 arrives (prefetch hadn't finished yet).
    report_scroll(&mut app, scroll, 300.);
    assert_eq!(PAGING_REQUESTS.with(Cell::get), 1);
    report_scroll(&mut app, scroll, 0.);

    let row20 = "Synthetic reading 20";
    let find_y = |app: &MenuHarness, label: &str| {
        app.texts
            .iter()
            .find_map(|(node, value)| {
                (value == label)
                    .then(|| app.core.measure(*node))
                    .flatten()
                    .map(|m| m.page.y.0)
            })
            .unwrap_or_else(|| panic!("{label} must be visible"))
    };
    let before_page1 = find_y(&app, row20);
    assert!(app.core.component_event(
        app.labels["Publish page 1"],
        EventKind::Press,
        &EventPayload::None
    ));
    app.settle();
    let drift1 = (find_y(&app, row20) - before_page1).abs();
    assert!(
        drift1 <= 1.,
        "page 1 arriving after hitting top drifted global row 20 by {drift1}pt"
    );

    // Without waiting 250ms, keep scrolling upward in the SAME continuous burst:
    // leaving the top edge after page 1 settled must have re-armed prefetch so
    // page 2 triggers immediately on approaching the new top.
    let settled_y = app.scroll_offsets.get(&scroll).map_or(0., |p| p.y.0);
    assert!(
        settled_y > 400.,
        "page 1 should have moved offset away from top: {settled_y}"
    );
    report_scroll(&mut app, scroll, 250.);
    assert_eq!(
        PAGING_REQUESTS.with(Cell::get),
        2,
        "continuous upward scroll after page 1 settled must immediately prefetch page 2"
    );
    report_scroll(&mut app, scroll, 0.);
    let row10 = "Synthetic reading 10";
    let before_page2 = find_y(&app, row10);
    assert!(app.core.component_event(
        app.labels["Publish page 2"],
        EventKind::Press,
        &EventPayload::None
    ));
    app.settle();
    let drift2 = (find_y(&app, row10) - before_page2).abs();
    assert!(
        drift2 <= 1.,
        "page 2 arriving after hitting top drifted global row 10 by {drift2}pt"
    );
}

#[test]
fn earlier_pages_stop_old_glide_without_interrupting_an_active_drag() {
    use nsh_core::{EventKind, EventPayload, element::Root};

    use crate::nsh::ui::shell::menu::tests::MenuHarness;

    #[component]
    fn FastScrollReading() -> impl IntoElement {
        let captured = source("fast-momentum");
        let transcript_source = captured.clone();
        let complete = projected_with_roles(
            rows::next_namespace(),
            [MessageRole::User, MessageRole::Assistant]
                .into_iter()
                .cycle()
                .take(36),
        );
        let page0 = complete[24..36].to_vec();
        let page1 = complete[12..36].to_vec();
        let page2 = complete;
        let published = signal(page0);
        let cache_revision = signal(1_u64);
        let reading = ReadingState::new(element_ref());
        reading.set_follow(captured.clone(), false);
        let copy = signal_with(
            Rc::new(std::cell::RefCell::new(octarium_i18n::I18n::new(
                Default::default(),
            ))),
            SignalEquals::Never,
        );
        view()
            .flex_col()
            .w_full()
            .h_full()
            .child(transcript(
                captured,
                TranscriptContext {
                    active: None,
                    source: computed(move || Some(transcript_source.clone())),
                    rows: computed(move || published.get()),
                    reading,
                    paging: Some(HistoryPaging {
                        status: computed(move || {
                            Some(HistoryReadStatus {
                                load: HistoryLoad::Idle,
                                stale: false,
                                cache_revision: cache_revision.get(),
                                reader_revision: 1,
                                pages: 0,
                                has_newer: false,
                            })
                        }),
                        has_earlier: computed(move || cache_revision.get() < 3),
                        has_newer: computed(|| false),
                        detached: computed(|| false),
                        request_generation: computed(|| 1),
                        request: Rc::new(|_, _, _| {
                            PAGING_REQUESTS.with(|r| r.set(r.get() + 1));
                            Ok(())
                        }),
                    }),
                    message_navigation: None,
                    inset: computed(|| 0.0),
                    copy: copy.read_only(),
                },
                history_feedback,
            ))
            .child(
                view()
                    .optional_label(Some("Publish page 1".into()))
                    .on_press(move || {
                        published.set(page1.clone());
                        cache_revision.set(2);
                    }),
            )
            .child(
                view()
                    .optional_label(Some("Publish page 2".into()))
                    .on_press(move || {
                        published.set(page2.clone());
                        cache_revision.set(3);
                    }),
            )
    }

    PAGING_REQUESTS.with(|v| v.set(0));
    let mut app = MenuHarness::new(&Root::new::<FastScrollReading>(|| ()), 900., 500.);
    let scroll = *app.vertical_scrolls.iter().next().unwrap();
    report_scroll(&mut app, scroll, 600.);

    app.enable_scroll_physics(scroll);
    app.begin_trackpad_scroll(scroll);
    app.move_trackpad_scroll(scroll, -340.);
    app.end_trackpad_scroll(scroll, -4_000.);
    app.advance_scroll_frame(scroll);
    assert_eq!(PAGING_REQUESTS.with(Cell::get), 1);
    let arrival = app.scroll_offsets[&scroll].y.0;
    assert!(
        (0. ..260.).contains(&arrival) && arrival > 20.,
        "a glide must still be moving when the page arrives: {arrival}"
    );

    let find_visible_label_y = |app: &MenuHarness| {
        let viewport = app.core.measure(scroll).expect("scroll viewport");
        app.texts
            .iter()
            .filter_map(|(node, value)| {
                let y = app.core.measure(*node)?.page.y.0;
                (value.starts_with("Synthetic reading ")
                    && y >= viewport.page.y.0
                    && y < viewport.page.y.0 + viewport.frame.size.height.0)
                    .then(|| (value.clone(), y))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .expect("a visible reading row must be measured")
    };
    let assert_anchor = |app: &MenuHarness, (label, before): &(String, f32)| {
        let after = app
            .texts
            .iter()
            .find_map(|(node, value)| {
                (value == label)
                    .then(|| app.core.measure(*node))
                    .flatten()
                    .map(|m| m.page.y.0)
            })
            .unwrap_or_else(|| panic!("reading row {label} must still be visible"));
        assert!(
            (after - before).abs() <= 1.,
            "{label} drifted from {before} to {after}"
        );
    };
    let publish = |app: &mut MenuHarness, label| {
        assert!(
            app.core
                .component_event(app.labels[label], EventKind::Press, &EventPayload::None)
        );
        app.settle();
    };

    let anchor = find_visible_label_y(&app);
    publish(&mut app, "Publish page 1");
    assert_anchor(&app, &anchor);
    // ScrollBy alone preserves the old glide. Advance real NSH physics after
    // acknowledging the splice to verify no residual glide moves this row.
    for _ in 0..8 {
        app.advance_scroll_frame(scroll);
        assert_anchor(&app, &anchor);
    }

    let settled = app.scroll_offsets[&scroll].y.0;
    assert!(
        settled > 400.,
        "page 1 must open room for the next upward gesture"
    );
    app.begin_trackpad_scroll(scroll);
    app.move_trackpad_scroll(scroll, 260. - settled);
    assert_eq!(
        PAGING_REQUESTS.with(Cell::get),
        2,
        "fresh drag must be able to prefetch"
    );
    let anchor = find_visible_label_y(&app);
    publish(&mut app, "Publish page 2");
    assert_anchor(&app, &anchor);
    // This time the reader's fingers were still down at publication. Releasing
    // them should start a glide, which a redundant ScrollTo would silently kill.
    let before_release = app.scroll_offsets[&scroll].y.0;
    app.end_trackpad_scroll(scroll, -1_000.);
    app.advance_scroll_frame(scroll);
    assert!(app.scroll_offsets[&scroll].y.0 < before_release - 1.);
}
