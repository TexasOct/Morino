use std::{collections::HashMap, path::Path};

use nsh_core::{ApproxTextEngine, Core, EllipsizeMode, MountItem, Size, element::Root};
use octarium_api::{BackendId, WorkspaceKey};
use octarium_domain::{
    settings::locale::SupportedLocale,
    workspace::{ProjectId, WorkspaceId},
};

use super::*;
use crate::nsh::ui::shell::sidebar::{
    binding::Target,
    summary::Summary,
};

const TITLE: &str = "继续优化包含很长中文和 English words 的工作区标题";
const BRANCH: &str = "release/2026/very-long-feature-name";
const PROJECT: &str = "特别长的跨主机测试项目名称";
const HOST: &str = "very-long-hostname.workspace.example.local";
const WORKTREE: &str = "linked-worktree-for-the-release-2026-feature";
const SHORT_METADATA: [&str; 4] = ["main", "app", "mini.local", "feature"];
const LONG_METADATA: [&str; 4] = [BRANCH, PROJECT, HOST, WORKTREE];

#[derive(Clone, PartialEq, Props)]
struct FixtureProps {
    activity_view: Prop<bool>,
    short: Prop<bool>,
    width: Prop<f32>,
}

#[component]
fn Fixture(props: FixtureProps) -> impl IntoElement {
    let [branch, project, host, worktree] = if props.short.get() {
        SHORT_METADATA
    } else {
        LONG_METADATA
    };
    let row = signal(Row {
        service: None,
        request: 0,
        target: Target::Workspace(
            ProjectId::from_persisted_path(Path::new("/projects/fixture")).unwrap(),
            WorkspaceKey {
                backend: BackendId::parse("fixture").unwrap(),
                workspace: WorkspaceId::parse("worktree").unwrap(),
            },
        ),
        occurrence: 0,
        title: TITLE.into(),
        diagnostic: None,
        expanded: false,
        selected: true,
        summary: Some(Summary {
            daemon: host.into(),
            host_index: 0,
            project: props.activity_view.get().then(|| project.into()),
            project_title: project.into(),
            git: Some(crate::nsh::window::model::WorkspaceGitSummary {
                branch: Some(branch.into()),
                worktree: Path::new("/worktrees").join(worktree),
                linked_worktree: true,
            }),
            agents: Vec::new(),
            status: octarium_ui_theme::style::StatusLight::Running,
        }),
        section_start: false,
    });
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
        SignalEquals::Never,
    );
    view()
        .w(px(props.width.get()))
        .child(row_content(row.read_only(), false, copy.read_only()))
}

#[test]
fn long_workspace_metadata_truncates_as_one_line_in_both_views() {
    assert_metadata_layout(LONG_METADATA);
}

#[test]
fn short_workspace_metadata_keeps_room_for_icons() {
    assert_metadata_layout(SHORT_METADATA);
}

fn assert_metadata_layout(captions: [&str; 4]) {
    let [branch, _, host, worktree] = captions;
    let facts = [branch, worktree, host];
    let short = captions == SHORT_METADATA;
    for width in [132.0, 244.0, 312.0] {
        for activity_view in [false, true] {
            let size = Size::new(px(400.0), px(120.0));
            let mut core = Core::new(ApproxTextEngine, size);
            core.set_components(nsh_base::registry());
            core.mount_root(&Root::new::<Fixture>(move || FixtureProps {
                activity_view: activity_view.into(),
                short: short.into(),
                width: width.into(),
            }));
            let mut texts = HashMap::new();
            for _ in 0..16 {
                core.run_component_tasks();
                let Some(batch) = core.commit() else { continue };
                for item in batch.items {
                    if let MountItem::Text { id, text, .. } = item {
                        let caption = text.text.to_string();
                        if caption == TITLE || facts.contains(&caption.as_str()) {
                            assert_eq!((text.max_lines, text.ellipsize), (1, EllipsizeMode::Tail));
                            texts.insert(caption, id);
                        }
                    }
                }
            }
            let measure = |caption: &str| core.measure(texts[caption]).unwrap();
            let title = measure(TITLE);
            let mut right = title.page.x.0;
            for fact in facts {
                let caption = measure(fact);
                assert!(title.page.y.0 < caption.page.y.0);
                assert!(caption.page.x.0 > right, "each fact reserves icon space");
                right = caption.page.x.0 + caption.frame.size.width.0;
                assert!(right <= width + 0.5, "{fact}: right={right}, width={width}");
            }
        }
    }
}

#[test]
fn unobserved_git_metadata_omits_dash_placeholders() {
    #[component]
    fn UnobservedFixture() -> impl IntoElement {
        let row = signal(Row {
            service: None,
            request: 0,
            target: Target::Workspace(
                ProjectId::from_persisted_path(Path::new("/projects/fixture")).unwrap(),
                WorkspaceKey {
                    backend: BackendId::parse("fixture").unwrap(),
                    workspace: WorkspaceId::parse("worktree").unwrap(),
                },
            ),
            occurrence: 0,
            title: "Workspace".into(),
            diagnostic: None,
            expanded: false,
            selected: false,
            summary: Some(Summary {
                daemon: "mini-texas.local".into(),
                host_index: 0,
                project: None,
                project_title: "minipi-ui".into(),
                git: None,
                agents: Vec::new(),
                status: octarium_ui_theme::style::StatusLight::Running,
            }),
            section_start: false,
        });
        let copy = signal_with(
            Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
            SignalEquals::Never,
        );
        view()
            .w(px(260.0))
            .child(row_content(row.read_only(), false, copy.read_only()))
    }
    let size = Size::new(px(260.0), px(100.0));
    let mut core = Core::new(ApproxTextEngine, size);
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<UnobservedFixture>(|| ()));
    let mut texts = Vec::new();
    for _ in 0..16 {
        core.run_component_tasks();
        let Some(batch) = core.commit() else { continue };
        for item in batch.items {
            if let MountItem::Text { text, .. } = item {
                texts.push(text.text.to_string());
            }
        }
    }
    assert!(texts.iter().any(|t| t == "mini-texas.local"));
    assert!(!texts.iter().any(|t| t == "–"));
}

#[test]
fn main_checkout_uses_localized_project_dir_and_renders_agent_icons() {
    #[component]
    fn MainCheckoutFixture() -> impl IntoElement {
        let row = signal(Row {
            service: None,
            request: 0,
            target: Target::Workspace(
                ProjectId::from_persisted_path(Path::new("/projects/minipi-ui")).unwrap(),
                WorkspaceKey {
                    backend: BackendId::parse("fixture").unwrap(),
                    workspace: WorkspaceId::parse("main-ws").unwrap(),
                },
            ),
            occurrence: 0,
            title: "Main workspace".into(),
            diagnostic: None,
            expanded: false,
            selected: true,
            summary: Some(Summary {
                daemon: "mini-texas.local".into(),
                host_index: 0,
                project: None,
                project_title: "minipi-ui".into(),
                git: Some(crate::nsh::window::model::WorkspaceGitSummary {
                    branch: Some("main".into()),
                    worktree: Path::new("/projects/minipi-ui").to_path_buf(),
                    linked_worktree: false,
                }),
                agents: vec![
                    octarium_ui_theme::brand::agent_mark("pi").expect("pi mark"),
                    octarium_ui_theme::brand::agent_mark("codex").expect("codex mark"),
                ],
                status: octarium_ui_theme::style::StatusLight::Running,
            }),
            section_start: false,
        });
        let copy = signal_with(
            Rc::new(RefCell::new(I18n::new(SupportedLocale::ZhCn))),
            SignalEquals::Never,
        );
        view()
            .w(px(260.0))
            .child(row_content(row.read_only(), false, copy.read_only()))
    }
    let size = Size::new(px(260.0), px(100.0));
    let mut core = Core::new(ApproxTextEngine, size);
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<MainCheckoutFixture>(|| ()));
    let mut texts = Vec::new();
    let mut drawings = 0usize;
    for _ in 0..16 {
        core.run_component_tasks();
        let Some(batch) = core.commit() else { continue };
        for item in batch.items {
            match item {
                MountItem::Text { text, .. } => texts.push(text.text.to_string()),
                MountItem::Canvas { .. } => drawings += 1,
                _ => {}
            }
        }
    }
    assert!(texts.iter().any(|t| t == "main"));
    assert!(texts.iter().any(|t| t == "mini-texas.local"));
    assert!(!texts.iter().any(|t| t == "项目目录"));
    assert!(!texts.iter().any(|t| t == "minipi-ui"));
    assert!(drawings >= 2);
}
