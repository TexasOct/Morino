use super::*;
use crate::nsh::window::model::{ProjectRow as RegistryProject, Status};

#[test]
fn expanded_empty_project_has_a_scoped_create_row_only_in_project_view() {
    let (snapshot, _) = crate::runtime::tests::rename::model();
    let mut model = Model::from(snapshot);
    let workspace = model.workspaces.pop().unwrap();
    let project = workspace.project_id.clone();
    model.projects.push(RegistryProject {
        archived: false,
        id: project.clone(),
        title: workspace.project.clone(),
        version: None,
    });
    let mut binding = Binding::default();
    let rows = binding.rows(
        &model,
        &Default::default(),
        Mode::Projects,
        &Default::default(),
    );
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].target, Target::Project(project.clone()));
    assert_eq!(rows[1].target, Target::NewWorkspace(project.clone()));
    assert_eq!(rows[1].service, model.registry_service);
    assert!(!rows[1].selected);
    assert!(
        binding
            .rows(
                &model,
                &Default::default(),
                Mode::Activity,
                &Default::default()
            )
            .is_empty()
    );

    binding.toggle(&project);
    assert_eq!(
        binding
            .rows(
                &model,
                &Default::default(),
                Mode::Projects,
                &Default::default()
            )
            .len(),
        1
    );
    binding.toggle(&project);
    model.projects.last_mut().unwrap().archived = true;
    assert!(
        binding
            .rows(
                &model,
                &Default::default(),
                Mode::Projects,
                &Default::default()
            )
            .is_empty()
    );
    model.workspaces.push(workspace);
    let rows = binding.rows(
        &model,
        &Default::default(),
        Mode::Projects,
        &Default::default(),
    );
    assert_eq!(rows.len(), 2);
    assert!(matches!(&rows[1].target, Target::Workspace(id, _) if id == &project));
    assert!(
        binding
            .rows(
                &model,
                &Default::default(),
                Mode::Activity,
                &Default::default()
            )
            .iter()
            .any(|row| matches!(&row.target, Target::Workspace(id, _) if id == &project))
    );
}

#[test]
fn activity_view_includes_collapsed_workspaces_without_changing_disclosure() {
    let (snapshot, _) = crate::runtime::tests::rename::model();
    let mut model = Model::from(snapshot);
    let primary = model.workspaces[0].clone();
    let mut observed = primary.clone();
    observed.key.workspace = octarium_domain::workspace::WorkspaceId::parse("observed").unwrap();
    model.workspaces.push(observed.clone());
    model.projects.push(RegistryProject {
        archived: false,
        id: primary.project_id.clone(),
        title: primary.project.clone(),
        version: None,
    });
    model.server_hostname = Some("remote-host".into());

    let mut binding = Binding::default();
    assert_eq!(
        binding
            .rows(
                &model,
                &Default::default(),
                Mode::Projects,
                &Default::default()
            )
            .len(),
        3
    );
    binding.toggle(&primary.project_id);
    assert_eq!(
        binding
            .rows(
                &model,
                &Default::default(),
                Mode::Projects,
                &Default::default()
            )
            .len(),
        1
    );
    let rows = binding.rows(
        &model,
        &Default::default(),
        Mode::Activity,
        &Default::default(),
    );
    assert_eq!(rows.len(), 2);
    assert!(rows[0].section_start);
    assert!(!rows[1].section_start);
    let summary = rows[0].summary.as_ref().unwrap();
    assert_eq!(
        summary.status,
        octarium_ui_theme::style::StatusLight::Normal,
        "an unreported workspace is normal, not a daemon light"
    );
    assert_eq!(summary.project.as_deref(), Some(primary.project.as_str()));
    assert_eq!(summary.daemon, "remote-host");
    assert_eq!(
        binding
            .rows(
                &model,
                &Default::default(),
                Mode::Projects,
                &Default::default()
            )
            .len(),
        1
    );

    model.selected = Some(primary.key.clone());
    model.status = Status::Observing;
    model.service = model.registry_service.clone();
    std::sync::Arc::make_mut(&mut model.member_activity).insert(
        observed.key.clone(),
        octarium_api::observe::summary::WorkspaceActivity {
            activity: octarium_api::observe::summary::Activity::NeedsAttention,
            running: 0,
        },
    );
    let rows = binding.rows(
        &model,
        &Default::default(),
        Mode::Activity,
        &Default::default(),
    );
    assert_eq!(
        rows[0].target,
        Target::Workspace(observed.project_id, observed.key)
    );
    assert!(!rows[0].selected);
    assert_eq!(
        rows[0].status(),
        octarium_ui_theme::style::StatusLight::Running
    );
    assert_eq!(
        rows[1].status(),
        octarium_ui_theme::style::StatusLight::Normal
    );
    assert!(rows.iter().all(|row| row.section_start));
}

#[test]
fn ordered_rows_respects_local_project_order_only_in_project_view() {
    let dir = tempfile::tempdir().unwrap();
    let store =
        octarium_ui_store::ClientStore::open_on(dir.path(), crate::async_runtime::runtime())
            .unwrap();
    let (mut snapshot, _) = crate::runtime::tests::rename::model();
    let ws_a = snapshot.workspaces.pop().unwrap();
    let p_a = ws_a.project_id.clone();
    let p_b = ProjectId::from_persisted_path(std::path::Path::new("/project-b")).unwrap();
    let p_c = ProjectId::from_persisted_path(std::path::Path::new("/project-c")).unwrap();
    snapshot.projects = vec![
        RegistryProject {
            archived: false,
            id: p_a.clone(),
            title: "Project A".into(),
            version: None,
        },
        RegistryProject {
            archived: false,
            id: p_b.clone(),
            title: "Project B".into(),
            version: None,
        },
        RegistryProject {
            archived: false,
            id: p_c.clone(),
            title: "Project C".into(),
            version: None,
        },
    ];
    let mut ws_b = ws_a.clone();
    ws_b.project_id = p_b.clone();
    ws_b.key.workspace = octarium_domain::workspace::WorkspaceId::parse("ws-b").unwrap();
    snapshot.workspaces = vec![ws_a, ws_b];
    let model = Model::from(snapshot);
    let backend = model.registry_service.as_ref().unwrap().backend.clone();

    use octarium_ui_store::{Patch, ProjectKey, ProjectListOrderIntent, Revision};
    let key = |project: &ProjectId| ProjectKey {
        backend: backend.clone(),
        project: project.clone(),
    };
    store
        .submit(Patch::ProjectOrder {
            backend: backend.clone(),
            expected: Revision(0),
            intent: ProjectListOrderIntent::Move {
                moved: key(&p_b),
                before: Some(key(&p_a)),
                visible: vec![key(&p_a), key(&p_b)],
            },
        })
        .unwrap();

    let mut binding = Binding::default();
    let project_rows = binding.ordered_rows(
        &model,
        &Default::default(),
        Mode::Projects,
        &Default::default(),
        Some(&store),
    );
    let project_order: Vec<_> = project_rows
        .iter()
        .filter_map(|r| match &r.target {
            Target::Project(id) => Some(id.clone()),
            _ => None,
        })
        .collect();
    // Ranked projects [B, A] come first; unranked new project C appends stably.
    assert_eq!(project_order, vec![p_b, p_a, p_c]);

    // Activity mode ignores project list ordering and groups by workspace status.
    let activity_rows = binding.ordered_rows(
        &model,
        &Default::default(),
        Mode::Activity,
        &Default::default(),
        Some(&store),
    );
    assert!(
        activity_rows
            .iter()
            .all(|r| matches!(r.target, Target::Workspace(..)))
    );
}
